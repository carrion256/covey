use std::time::Instant;

use rusqlite::{OptionalExtension, Transaction, params};

use crate::{
    Covey,
    error::{CoveyError, Result},
    model::{
        ArtifactKind, ChangesRequestedFollowupReconcileResult, ClaimState, CompletionPolicy,
        DecideReviewReq, EventType, FailedReviewVerdict, ObjectType, PublishArtifactReq,
        ReconcileChangesRequestedFollowupsReq, RecordPermissiveLandingReceiptReq,
        ReviewDecisionResult, ReviewState, ReviewVerdict, SessionRole, SubtaskId, SubtaskKind,
        SubtaskState, SubtaskTitle, review_state_name, review_verdict_name, subtask_kind_name,
        subtask_state_name,
    },
    ops::queue::{
        enqueue_approved_subtask_for_apply_tx, record_direct_applied_openspec_archive_blocker_tx,
    },
    queries::{load_artifact_tx, load_review_tx, load_session_tx, load_subtask_tx},
    store::{append_session_event, refresh_meta_task_state},
    validators::{
        MAX_BASE_REV_LEN, MAX_DIGEST_LEN, MAX_OBJECT_ID_LEN, MAX_PATH_LEN,
        detach_subtask_claim_and_reservations_tx, ensure_artifact_digest_unused,
        ensure_artifact_exists, ensure_length, ensure_meta_task_is_schedulable,
        ensure_no_open_review_round, ensure_subtask_transition, ensure_transition,
        require_active_session, require_current_claim, require_role, require_runtime_attestation,
        require_session_can_claim_kind, require_session_can_request_review, subtask_exists,
    },
};

const fn artifact_kind_name(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::PatchBundle => "patch_bundle",
        ArtifactKind::IsolatedCommitRef => "isolated_commit_ref",
        ArtifactKind::TreeBundle => "tree_bundle",
        ArtifactKind::FindingsBundle => "findings_bundle",
        ArtifactKind::VerificationBundle => "verification_bundle",
    }
}

const fn is_applyable_artifact_kind(kind: ArtifactKind) -> bool {
    matches!(
        kind,
        ArtifactKind::PatchBundle | ArtifactKind::IsolatedCommitRef | ArtifactKind::TreeBundle
    )
}

fn ensure_artifact_allowed_for_policy(
    policy: CompletionPolicy,
    artifact_kind: ArtifactKind,
) -> Result<()> {
    let allowed = match policy {
        CompletionPolicy::Direct => false,
        CompletionPolicy::Reviewed => !is_applyable_artifact_kind(artifact_kind),
        CompletionPolicy::CanonicalApply => true,
    };
    if allowed {
        Ok(())
    } else {
        Err(CoveyError::CompletionPolicyViolation {
            operation: format!("publish_artifact:{artifact_kind}"),
            policy,
        })
    }
}

fn require_review_policy(policy: CompletionPolicy, operation: &str) -> Result<()> {
    if policy == CompletionPolicy::Direct {
        Err(CoveyError::CompletionPolicyViolation {
            operation: operation.to_owned(),
            policy,
        })
    } else {
        Ok(())
    }
}

impl Covey {
    /// Publishes an immutable artifact for a work subtask.
    pub fn publish_artifact(&self, req: PublishArtifactReq) -> Result<()> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                &req.session_token,
                "publish_artifact",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    ensure_length("claim_id", &req.claim_id, MAX_OBJECT_ID_LEN)?;
                    ensure_length("artifact_digest", &req.artifact_digest, MAX_DIGEST_LEN)?;
                    ensure_length("base_rev", &req.base_rev, MAX_BASE_REV_LEN)?;
                    ensure_length("manifest_path", &req.manifest_path, MAX_PATH_LEN)?;
                    ensure_length(
                        "changed_paths_digest",
                        &req.changed_paths_digest,
                        MAX_DIGEST_LEN,
                    )?;
                    let claim = require_current_claim(
                        tx,
                        &req.session_token,
                        &req.claim_id,
                        req.fence_seq,
                    )?;
                    let session = require_active_session(tx, &req.session_token)?;
                    let subtask = load_subtask_tx(tx, &claim.subtask_id)?;
                    ensure_meta_task_is_schedulable(tx, &subtask.meta_task_id)?;
                    require_session_can_claim_kind(&session, subtask.kind())?;
                    if subtask.kind() != SubtaskKind::Work {
                        return Err(CoveyError::ReviewKindMismatch);
                    }
                    ensure_artifact_allowed_for_policy(
                        subtask.completion_policy(),
                        req.artifact_kind,
                    )?;
                    if let Some(existing) = load_artifact_tx(tx, req.artifact_digest.as_str())
                        .map(Some)
                        .or_else(|error| match error {
                            CoveyError::ArtifactNotFound => Ok(None),
                            other => Err(other),
                        })?
                    {
                        if existing.artifact_kind != req.artifact_kind
                            || existing.base_rev != req.base_rev
                            || existing.produced_by_subtask_id != subtask.subtask_id
                            || existing.produced_by_session != req.session_token
                            || existing.manifest_path != req.manifest_path
                            || existing.changed_paths_digest != req.changed_paths_digest
                        {
                            return Err(CoveyError::ArtifactDigestCollision {
                                digest: req.artifact_digest.to_string(),
                            });
                        }
                        supersede_open_reviews_tx(
                            tx,
                            subtask.subtask_id.as_str(),
                            &subtask.meta_task_id,
                            req.artifact_digest.as_str(),
                            now,
                        )?;
                        if subtask
                            .artifact_digest()
                            .is_some_and(|digest| digest == &req.artifact_digest)
                            && subtask.state() == SubtaskState::ArtifactPublished
                        {
                            // A replay of the publication that is already the
                            // subtask's artifact changes nothing and appends no
                            // second `artifact_published` event.
                            return Ok(());
                        }
                        ensure_subtask_transition(
                            subtask.kind(),
                            subtask.state(),
                            SubtaskState::ArtifactPublished,
                        )?;
                        let updated = tx.execute(
                            r#"
                            UPDATE subtasks
                            SET artifact_digest = ?2,
                                state = ?3,
                                updated_at = ?4
                            WHERE subtask_id = ?1 AND state = ?5
                            "#,
                            params![
                                subtask.subtask_id,
                                req.artifact_digest,
                                subtask_state_name(SubtaskState::ArtifactPublished),
                                now,
                                subtask_state_name(subtask.state())
                            ],
                        )?;
                        if updated != 1 {
                            return Err(CoveyError::IllegalTransition {
                                from: subtask.state().into(),
                                to: SubtaskState::ArtifactPublished.into(),
                                object: ObjectType::Subtask,
                            });
                        }
                        append_session_event(
                            tx,
                            EventType::ArtifactPublished,
                            ObjectType::Artifact,
                            &req.artifact_digest,
                            &req.session_token,
                            &req,
                            now,
                        )?;
                        return Ok(());
                    }
                    ensure_subtask_transition(
                        subtask.kind(),
                        subtask.state(),
                        SubtaskState::ArtifactPublished,
                    )?;
                    ensure_artifact_digest_unused(tx, &req.artifact_digest)?;

                    tx.execute(
                        r#"
                        INSERT INTO artifacts (
                            artifact_digest, artifact_kind, base_rev, produced_by_subtask_id,
                            produced_by_session, manifest_path, changed_paths_digest, created_at
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                        "#,
                        params![
                            req.artifact_digest,
                            artifact_kind_name(req.artifact_kind),
                            req.base_rev,
                            subtask.subtask_id,
                            req.session_token,
                            req.manifest_path,
                            req.changed_paths_digest,
                            now
                        ],
                    )?;
                    supersede_open_reviews_tx(
                        tx,
                        subtask.subtask_id.as_str(),
                        &subtask.meta_task_id,
                        req.artifact_digest.as_str(),
                        now,
                    )?;
                    let updated = tx.execute(
                        r#"
                        UPDATE subtasks
                        SET artifact_digest = ?2,
                            state = ?3,
                            updated_at = ?4
                        WHERE subtask_id = ?1 AND state = ?5
                        "#,
                        params![
                            subtask.subtask_id,
                            req.artifact_digest,
                            subtask_state_name(SubtaskState::ArtifactPublished),
                            now,
                            subtask_state_name(subtask.state())
                        ],
                    )?;
                    if updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: subtask.state().into(),
                            to: SubtaskState::ArtifactPublished.into(),
                            object: ObjectType::Subtask,
                        });
                    }
                    append_session_event(
                        tx,
                        EventType::ArtifactPublished,
                        ObjectType::Artifact,
                        &req.artifact_digest,
                        &req.session_token,
                        &req,
                        now,
                    )?;
                    Ok(())
                },
            )
        });
        self.log_operation(
            "publish_artifact",
            &req.session_token,
            started_at,
            &result,
            |_| {
                vec![
                    format!("claim:{}", req.claim_id),
                    format!("artifact:{}", req.artifact_digest),
                ]
            },
        );
        result
    }

    /// Creates a review request for the current artifact digest of a work subtask.
    pub fn request_review(&self, req: crate::model::RequestReviewReq) -> Result<String> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "request_review",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = require_active_session(tx, req.session_token.as_str())?;
                    require_session_can_request_review(&session)?;
                    ensure_length("subtask_id", &req.subtask_id, MAX_OBJECT_ID_LEN)?;
                    ensure_length("artifact_digest", &req.artifact_digest, MAX_DIGEST_LEN)?;
                    let subtask = load_subtask_tx(tx, &req.subtask_id)?;
                    if subtask.kind() != SubtaskKind::Work {
                        return Err(CoveyError::ReviewKindMismatch);
                    }
                    require_review_policy(subtask.completion_policy(), "request_review")?;
                    ensure_meta_task_is_schedulable(tx, &subtask.meta_task_id)?;
                    if subtask.artifact_digest() != Some(&req.artifact_digest) {
                        return Err(CoveyError::UnknownArtifactDigest {
                            digest: req.artifact_digest.to_string(),
                        });
                    }
                    ensure_artifact_exists(tx, &req.artifact_digest)?;
                    ensure_no_open_review_round(tx, &req.subtask_id, &req.artifact_digest)?;
                    ensure_subtask_transition(
                        subtask.kind(),
                        subtask.state(),
                        SubtaskState::ReviewPending,
                    )?;

                    let review_subtask_id = req
                        .review_subtask_id
                        .clone()
                        .unwrap_or_else(|| {
                            SubtaskId::parse(crate::model::make_id("subtask"))
                                .expect("generated subtask id must be valid")
                        });
                    ensure_length("review_subtask_id", &review_subtask_id, MAX_OBJECT_ID_LEN)?;
                    if subtask_exists(tx, &review_subtask_id)? {
                        return Err(CoveyError::DuplicateSubtaskId {
                            subtask_id: review_subtask_id.clone(),
                        });
                    }
                    tx.execute(
                        r#"
                        INSERT INTO subtasks (
                            subtask_id, meta_task_id, title, kind, review_target_subtask_id,
                            review_target_artifact_digest, state, current_claim_id, artifact_digest,
                            priority, completion_policy, routing_key, created_at, updated_at
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?9, ?10, ?11, ?11)
                        "#,
                        params![
                            review_subtask_id.as_str(),
                            subtask.meta_task_id,
                            format!("review {}", req.artifact_digest),
                            subtask_kind_name(SubtaskKind::Review),
                            req.subtask_id.as_str(),
                            req.artifact_digest.as_str(),
                            subtask_state_name(SubtaskState::Available),
                            req.priority.get(),
                            crate::model::completion_policy_name(subtask.completion_policy()),
                            subtask.routing_key().as_str(),
                            now
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO subtask_fence_counter (subtask_id, next_fence_seq) VALUES (?1, 1)",
                        params![review_subtask_id],
                    )?;
                    let review_id = crate::model::make_id("review");
                    tx.execute(
                        r#"
                        INSERT INTO reviews (
                            review_id, subtask_id, artifact_digest, reviewer_session, review_subtask_id,
                            verdict, findings_digest, state, created_at, updated_at
                        ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, ?7, ?7)
                        "#,
                        params![
                            review_id,
                            req.subtask_id.as_str(),
                            req.artifact_digest.as_str(),
                            req.session_token.as_str(),
                            review_subtask_id,
                            review_state_name(ReviewState::Requested),
                            now
                        ],
                    )?;
                    let updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, updated_at = ?3 WHERE subtask_id = ?1 AND state = ?4 AND artifact_digest = ?5",
                        params![
                            req.subtask_id,
                            subtask_state_name(SubtaskState::ReviewPending),
                            now,
                            subtask_state_name(subtask.state()),
                            req.artifact_digest.as_str()
                        ],
                    )?;
                    if updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: subtask.state().into(),
                            to: SubtaskState::ReviewPending.into(),
                            object: ObjectType::Subtask,
                        });
                    }
                    append_session_event(
                        tx,
                        EventType::ReviewRequested,
                        ObjectType::Review,
                        &review_id,
                        req.session_token.as_str(),
                        &req,
                        now,
                    )?;
                    Ok(review_id)
                },
            )
        });
        self.log_operation(
            "request_review",
            req.session_token.as_str(),
            started_at,
            &result,
            |review_id| {
                vec![
                    format!("review:{review_id}"),
                    format!("subtask:{}", req.subtask_id),
                ]
            },
        );
        result
    }

    /// Decides a review and updates the reviewed subtask if the artifact is still current.
    pub fn decide_review(&self, req: DecideReviewReq) -> Result<ReviewDecisionResult> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                &req.session_token,
                "decide_review",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = crate::validators::require_role(
                        tx,
                        &req.session_token,
                        &[SessionRole::Reviewer],
                    )?;
                    ensure_length("review_id", &req.review_id, MAX_OBJECT_ID_LEN)?;
                    ensure_length("claim_id", &req.claim_id, MAX_OBJECT_ID_LEN)?;
                    ensure_length("findings_digest", &req.findings_digest, MAX_DIGEST_LEN)?;
                    let claim = require_current_claim(
                        tx,
                        &req.session_token,
                        &req.claim_id,
                        req.fence_seq,
                    )?;
                    let review = load_review_tx(tx, &req.review_id)?;
                    let review_subtask_id = review.review_subtask_id();
                    if claim.subtask_id.as_str() != review_subtask_id {
                        return Err(CoveyError::FenceTokenMismatch);
                    }
                    let review_subtask = load_subtask_tx(tx, review_subtask_id)?;
                    ensure_meta_task_is_schedulable(tx, &review_subtask.meta_task_id)?;
                    require_session_can_claim_kind(&session, review_subtask.kind())?;
                    let artifact = load_artifact_tx(tx, review.artifact_digest())?;
                    let producer_session = load_session_tx(tx, &artifact.produced_by_session)?;
                    if producer_session.agent_principal_id == session.agent_principal_id {
                        return Err(CoveyError::SeparationOfDutiesViolation {
                            reviewer_principal_id: session.agent_principal_id.as_str().to_owned(),
                            producer_principal_id: producer_session.agent_principal_id.as_str().to_owned(),
                        });
                    }
                    let work_subtask = load_subtask_tx(tx, review.subtask_id())?;
                    if work_subtask.artifact_digest().map(AsRef::as_ref)
                        != Some(review.artifact_digest())
                    {
                        let Some(current_artifact_digest) = work_subtask.artifact_digest().cloned()
                        else {
                            return Err(CoveyError::UnknownArtifactDigest {
                                digest: review.artifact_digest().to_owned(),
                            });
                        };
                        return Err(CoveyError::StaleReviewArtifact {
                            review_id: req.review_id.to_string(),
                            subtask_id: crate::model::SubtaskId::parse(review.subtask_id())?,
                            artifact_digest: crate::model::ArtifactDigest::parse(
                                review.artifact_digest(),
                            )?,
                            current_artifact_digest,
                        });
                    }
                    crate::validators::ensure_review_transition(review.state(), ReviewState::Decided)?;

                    let review_updated = tx.execute(
                        r#"
                        UPDATE reviews
                        SET reviewer_session = ?2,
                            verdict = ?3,
                            findings_digest = ?4,
                            state = ?5,
                            updated_at = ?6
                        WHERE review_id = ?1 AND state = ?7
                        "#,
                        params![
                            req.review_id,
                            req.session_token,
                            review_verdict_name(req.verdict),
                            req.findings_digest.as_str(),
                            review_state_name(ReviewState::Decided),
                            now,
                            review_state_name(review.state())
                        ],
                    )?;
                    if review_updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: review.state().into(),
                            to: ReviewState::Decided.into(),
                            object: ObjectType::Review,
                        });
                    }
                    ensure_subtask_transition(
                        review_subtask.kind(),
                        review_subtask.state(),
                        SubtaskState::Decided,
                    )?;
                    detach_subtask_claim_and_reservations_tx(
                        tx,
                        review_subtask_id,
                        ClaimState::Released,
                        now,
                    )?;
                    let subtask_updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, current_claim_id = NULL, updated_at = ?3 WHERE subtask_id = ?1 AND current_claim_id = ?4 AND state = ?5",
                        params![
                            review_subtask_id,
                            subtask_state_name(SubtaskState::Decided),
                            now,
                            claim.claim_id,
                            subtask_state_name(review_subtask.state())
                        ],
                    )?;
                    if subtask_updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: review_subtask.state().into(),
                            to: SubtaskState::Decided.into(),
                            object: ObjectType::Subtask,
                        });
                    }

                    let artifact = load_artifact_tx(tx, review.artifact_digest())?;
                    require_review_policy(work_subtask.completion_policy(), "decide_review")?;
                    let work_state = match req.verdict {
                        ReviewVerdict::Approve
                            if work_subtask.completion_policy() == CompletionPolicy::Reviewed =>
                        {
                            SubtaskState::Completed
                        }
                        ReviewVerdict::Approve if is_applyable_artifact_kind(artifact.artifact_kind) => {
                            SubtaskState::Approved
                        }
                        ReviewVerdict::Approve => SubtaskState::Applied,
                        ReviewVerdict::ChangesRequested => SubtaskState::ChangesRequested,
                        ReviewVerdict::Blocked => SubtaskState::Blocked,
                    };
                    ensure_subtask_transition(work_subtask.kind(), work_subtask.state(), work_state)?;
                    detach_subtask_claim_and_reservations_tx(
                        tx,
                        work_subtask.subtask_id.as_str(),
                        ClaimState::Released,
                        now,
                    )?;
                    let work_updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, current_claim_id = NULL, updated_at = ?3 WHERE subtask_id = ?1 AND artifact_digest = ?4 AND state = ?5",
                        params![
                            review.subtask_id(),
                            subtask_state_name(work_state),
                            now,
                            review.artifact_digest(),
                            subtask_state_name(work_subtask.state()),
                        ],
                    )?;
                    if work_updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: work_subtask.state().into(),
                            to: work_state.into(),
                            object: ObjectType::Subtask,
                        });
                    }

                    let decision = match FailedReviewVerdict::try_from(req.verdict) {
                        Err(ReviewVerdict::Approve) => ReviewDecisionResult::Approved {
                            review_id: req.review_id.clone(),
                        },
                        Err(failed_as_error) => {
                            unreachable!("failed verdict conversion returned {failed_as_error}")
                        }
                        Ok(failed_verdict) => {
                            let followup_subtask_id = create_review_followup_subtask_tx(
                                tx,
                                &work_subtask,
                                review.artifact_digest(),
                                req.findings_digest.as_str(),
                                req.session_token.as_str(),
                                req.review_id.as_str(),
                                now,
                            )?;
                            ReviewDecisionResult::Failed {
                                review_id: req.review_id.clone(),
                                verdict: failed_verdict,
                                followup_subtask_id,
                            }
                        }
                    };

                    append_session_event(
                        tx,
                        EventType::ReviewDecided,
                        ObjectType::Review,
                        &req.review_id,
                        &req.session_token,
                        &req,
                        now,
                    )?;

                    if matches!(req.verdict, ReviewVerdict::Approve)
                        && work_subtask.completion_policy() == CompletionPolicy::CanonicalApply
                        && is_applyable_artifact_kind(artifact.artifact_kind)
                    {
                        enqueue_approved_subtask_for_apply_tx(
                            tx,
                            &req.session_token,
                            review.subtask_id(),
                            review.artifact_digest(),
                            crate::model::SettlementTarget::Canonical,
                            now,
                            format!("auto-enqueue-approved-review:{}", req.review_id),
                        )?;
                    } else if matches!(req.verdict, ReviewVerdict::Approve)
                        && work_subtask.completion_policy() == CompletionPolicy::CanonicalApply
                    {
                        record_direct_applied_openspec_archive_blocker_tx(
                            tx,
                            &req.session_token,
                            review.subtask_id(),
                            review.artifact_digest(),
                            now,
                            format!("auto-openspec-archive-blocker-review:{}", req.review_id),
                        )?;
                    }
                    refresh_meta_task_state(tx, work_subtask.meta_task_id.as_str(), now)?;

                    Ok(decision)
                },
            )
        });
        self.log_operation(
            "decide_review",
            &req.session_token,
            started_at,
            &result,
            |decision| {
                vec![
                    format!("review:{}", decision.review_id()),
                    format!("claim:{}", req.claim_id),
                ]
            },
        );
        result
    }

    /// Records reviewer approval and an audit-only permissive landing receipt.
    ///
    /// This bypasses Authority apply-gate settlement by design. The receipt is
    /// Covey audit evidence for permissive fleet mode, not settlement evidence.
    ///
    /// Three gates hold by default: the opened workflow profile must opt in
    /// with `permissive_landing`, the reviewer must have a runtime attestation
    /// matching its session, and the artifact kind must be applyable.
    pub fn record_permissive_landing_receipt(
        &self,
        req: RecordPermissiveLandingReceiptReq,
    ) -> Result<ReviewDecisionResult> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                &req.session_token,
                "record_permissive_landing_receipt",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = crate::validators::require_role(
                        tx,
                        &req.session_token,
                        &[SessionRole::Reviewer],
                    )?;
                    if !self.workflow.permissive_landing {
                        return Err(CoveyError::CompletionPolicyViolation {
                            operation:
                                "record_permissive_landing_receipt:permissive_landing_disabled"
                                    .to_owned(),
                            policy: CompletionPolicy::CanonicalApply,
                        });
                    }
                    require_runtime_attestation(tx, &session)?;
                    ensure_length("review_id", &req.review_id, MAX_OBJECT_ID_LEN)?;
                    ensure_length("claim_id", &req.claim_id, MAX_OBJECT_ID_LEN)?;
                    ensure_length("artifact_digest", &req.artifact_digest, MAX_DIGEST_LEN)?;
                    ensure_length("findings_digest", &req.findings_digest, MAX_DIGEST_LEN)?;
                    ensure_length("target_ref", &req.target_ref, MAX_BASE_REV_LEN)?;
                    ensure_length("receipt_digest", &req.receipt_digest, MAX_DIGEST_LEN)?;
                    if let Some(landed_commit_oid) = &req.landed_commit_oid {
                        ensure_length(
                            "landed_commit_oid",
                            landed_commit_oid.as_str(),
                            MAX_OBJECT_ID_LEN,
                        )?;
                    }
                    let claim = require_current_claim(
                        tx,
                        &req.session_token,
                        &req.claim_id,
                        req.fence_seq,
                    )?;
                    let review = load_review_tx(tx, &req.review_id)?;
                    let review_subtask_id = review.review_subtask_id();
                    if claim.subtask_id.as_str() != review_subtask_id {
                        return Err(CoveyError::FenceTokenMismatch);
                    }
                    if review.artifact_digest() != req.artifact_digest.as_str() {
                        return Err(CoveyError::UnknownArtifactDigest {
                            digest: req.artifact_digest.to_string(),
                        });
                    }
                    let review_subtask = load_subtask_tx(tx, review_subtask_id)?;
                    ensure_meta_task_is_schedulable(tx, &review_subtask.meta_task_id)?;
                    require_session_can_claim_kind(&session, review_subtask.kind())?;
                    let artifact = load_artifact_tx(tx, review.artifact_digest())?;
                    let producer_session = load_session_tx(tx, &artifact.produced_by_session)?;
                    if producer_session.agent_principal_id == session.agent_principal_id {
                        return Err(CoveyError::SeparationOfDutiesViolation {
                            reviewer_principal_id: session.agent_principal_id.as_str().to_owned(),
                            producer_principal_id: producer_session.agent_principal_id.as_str().to_owned(),
                        });
                    }
                    let work_subtask = load_subtask_tx(tx, review.subtask_id())?;
                    if work_subtask.completion_policy() != CompletionPolicy::CanonicalApply {
                        return Err(CoveyError::CompletionPolicyViolation {
                            operation: "record_permissive_landing_receipt".to_owned(),
                            policy: work_subtask.completion_policy(),
                        });
                    }
                    if !is_applyable_artifact_kind(artifact.artifact_kind) {
                        return Err(CoveyError::CompletionPolicyViolation {
                            operation: format!(
                                "record_permissive_landing_receipt:{}",
                                artifact_kind_name(artifact.artifact_kind)
                            ),
                            policy: work_subtask.completion_policy(),
                        });
                    }
                    if work_subtask.artifact_digest().map(AsRef::as_ref)
                        != Some(review.artifact_digest())
                    {
                        let Some(current_artifact_digest) = work_subtask.artifact_digest().cloned()
                        else {
                            return Err(CoveyError::UnknownArtifactDigest {
                                digest: review.artifact_digest().to_owned(),
                            });
                        };
                        return Err(CoveyError::StaleReviewArtifact {
                            review_id: req.review_id.to_string(),
                            subtask_id: crate::model::SubtaskId::parse(review.subtask_id())?,
                            artifact_digest: crate::model::ArtifactDigest::parse(
                                review.artifact_digest(),
                            )?,
                            current_artifact_digest,
                        });
                    }
                    crate::validators::ensure_review_transition(
                        review.state(),
                        ReviewState::Decided,
                    )?;

                    let review_updated = tx.execute(
                        r#"
                        UPDATE reviews
                        SET reviewer_session = ?2,
                            verdict = ?3,
                            findings_digest = ?4,
                            state = ?5,
                            updated_at = ?6
                        WHERE review_id = ?1 AND state = ?7
                        "#,
                        params![
                            req.review_id,
                            req.session_token,
                            review_verdict_name(ReviewVerdict::Approve),
                            req.findings_digest,
                            review_state_name(ReviewState::Decided),
                            now,
                            review_state_name(review.state())
                        ],
                    )?;
                    if review_updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: review.state().into(),
                            to: ReviewState::Decided.into(),
                            object: ObjectType::Review,
                        });
                    }
                    ensure_subtask_transition(
                        review_subtask.kind(),
                        review_subtask.state(),
                        SubtaskState::Decided,
                    )?;
                    detach_subtask_claim_and_reservations_tx(
                        tx,
                        review_subtask_id,
                        ClaimState::Released,
                        now,
                    )?;
                    let subtask_updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, current_claim_id = NULL, updated_at = ?3 WHERE subtask_id = ?1 AND current_claim_id = ?4 AND state = ?5",
                        params![
                            review_subtask_id,
                            subtask_state_name(SubtaskState::Decided),
                            now,
                            claim.claim_id,
                            subtask_state_name(review_subtask.state())
                        ],
                    )?;
                    if subtask_updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: review_subtask.state().into(),
                            to: SubtaskState::Decided.into(),
                            object: ObjectType::Subtask,
                        });
                    }

                    ensure_subtask_transition(
                        work_subtask.kind(),
                        work_subtask.state(),
                        SubtaskState::Applied,
                    )?;
                    detach_subtask_claim_and_reservations_tx(
                        tx,
                        work_subtask.subtask_id.as_str(),
                        ClaimState::Released,
                        now,
                    )?;
                    let work_updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, current_claim_id = NULL, updated_at = ?3 WHERE subtask_id = ?1 AND artifact_digest = ?4 AND state = ?5",
                        params![
                            review.subtask_id(),
                            subtask_state_name(SubtaskState::Applied),
                            now,
                            review.artifact_digest(),
                            subtask_state_name(work_subtask.state())
                        ],
                    )?;
                    if work_updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: work_subtask.state().into(),
                            to: SubtaskState::Applied.into(),
                            object: ObjectType::Subtask,
                        });
                    }

                    tx.execute(
                        r#"
                        INSERT INTO permissive_landing_receipts (
                            review_id,
                            artifact_digest,
                            findings_digest,
                            target_ref,
                            landed_commit_oid,
                            receipt_digest,
                            recorded_by_session,
                            claim_id,
                            fence_seq,
                            created_at
                        )
                        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                        "#,
                        params![
                            req.review_id,
                            req.artifact_digest,
                            req.findings_digest,
                            req.target_ref,
                            req.landed_commit_oid.as_ref().map(AsRef::as_ref),
                            req.receipt_digest,
                            req.session_token,
                            req.claim_id,
                            req.fence_seq,
                            now
                        ],
                    )?;

                    append_session_event(
                        tx,
                        EventType::PermissiveLandingRecorded,
                        ObjectType::Review,
                        &req.review_id,
                        &req.session_token,
                        &req,
                        now,
                    )?;
                    refresh_meta_task_state(tx, work_subtask.meta_task_id.as_str(), now)?;

                    Ok(ReviewDecisionResult::Approved {
                        review_id: req.review_id.clone(),
                    })
                },
            )
        });
        self.log_operation(
            "record_permissive_landing_receipt",
            &req.session_token,
            started_at,
            &result,
            |decision| {
                vec![
                    format!("review:{}", decision.review_id()),
                    format!("claim:{}", req.claim_id),
                ]
            },
        );
        result
    }

    /// Reconciles decided changes-requested reviews into executable repair follow-up subtasks.
    pub fn reconcile_changes_requested_followups(
        &self,
        req: ReconcileChangesRequestedFollowupsReq,
    ) -> Result<ChangesRequestedFollowupReconcileResult> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "reconcile_changes_requested_followups",
                req.idempotency_key.as_str(),
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    require_role(
                        tx,
                        req.session_token.as_str(),
                        &[SessionRole::Orchestrator, SessionRole::Executor],
                    )?;
                    let followup_ids = ensure_changes_requested_followup_blocks_tx(
                        tx,
                        req.session_token.as_str(),
                        None,
                        None,
                        now,
                    )?;
                    ChangesRequestedFollowupReconcileResult::new(followup_ids)
                        .map_err(|reason| CoveyError::InvalidObservabilityRow { reason })
                },
            )
        });
        self.log_operation(
            "reconcile_changes_requested_followups",
            req.session_token.as_str(),
            started_at,
            &result,
            |result| {
                result
                    .followup_subtask_ids
                    .iter()
                    .map(|subtask_id| format!("subtask:{subtask_id}"))
                    .collect()
            },
        );
        result
    }
}

fn create_review_followup_subtask_tx(
    tx: &Transaction<'_>,
    source_subtask: &crate::model::SubtaskRow,
    source_artifact_digest: &str,
    findings_digest: &str,
    created_by_session: &str,
    review_id: &str,
    now: i64,
) -> Result<SubtaskId> {
    let followup_subtask_id = SubtaskId::parse(crate::model::make_id("subtask"))
        .expect("generated subtask ids are valid");
    let repair_scope = load_openspec_repair_scope_tx(tx, source_subtask.subtask_id.as_str())?;
    let title = SubtaskTitle::parse(repair_followup_title(
        source_subtask.subtask_id.as_str(),
        repair_scope.as_ref(),
    ))?;
    tx.execute(
        r#"
        INSERT INTO subtasks (
            subtask_id, meta_task_id, title, kind, review_target_subtask_id,
            review_target_artifact_digest, state, current_claim_id, artifact_digest,
            priority, completion_policy, routing_key, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, NULL, NULL, ?6, ?7, ?8, ?9, ?9)
        "#,
        params![
            followup_subtask_id.as_str(),
            source_subtask.meta_task_id.as_str(),
            title.as_str(),
            subtask_kind_name(SubtaskKind::Work),
            subtask_state_name(SubtaskState::Available),
            source_subtask.priority.get(),
            crate::model::completion_policy_name(source_subtask.completion_policy()),
            source_subtask.routing_key().as_str(),
            now,
        ],
    )?;
    tx.execute(
        "INSERT INTO subtask_fence_counter (subtask_id, next_fence_seq) VALUES (?1, 1)",
        params![followup_subtask_id.as_str()],
    )?;
    tx.execute(
        r#"
        INSERT INTO review_followup_subtasks (
            review_id, source_subtask_id, source_artifact_digest, findings_digest,
            followup_subtask_id, created_by_session, created_at,
            repair_source_path, repair_task_ref, repair_scenario_refs_json
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
        "#,
        params![
            review_id,
            source_subtask.subtask_id.as_str(),
            source_artifact_digest,
            findings_digest,
            followup_subtask_id.as_str(),
            created_by_session,
            now,
            repair_scope
                .as_ref()
                .map(|scope| scope.source_path.as_str()),
            repair_scope.as_ref().map(|scope| scope.task_ref.as_str()),
            repair_scope
                .as_ref()
                .map(|scope| scope.scenario_refs_json.as_str())
                .unwrap_or("[]"),
        ],
    )?;
    Ok(followup_subtask_id)
}

struct OpenSpecRepairScope {
    source_path: String,
    task_ref: String,
    scenario_refs: Vec<String>,
    scenario_refs_json: String,
}

fn load_openspec_repair_scope_tx(
    tx: &Transaction<'_>,
    source_subtask_id: &str,
) -> Result<Option<OpenSpecRepairScope>> {
    tx.query_row(
        r#"
        SELECT openspec_change_id, openspec_task_id, source_path, scenario_refs_json
        FROM openspec_subtask_scope
        WHERE subtask_id = ?1
        "#,
        params![source_subtask_id],
        |row| {
            let change_id: String = row.get(0)?;
            let task_id: String = row.get(1)?;
            let source_path: String = row.get(2)?;
            let scenario_refs_json: String = row.get(3)?;
            let scenario_refs = serde_json::from_str::<Vec<String>>(&scenario_refs_json)
                .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
            Ok(OpenSpecRepairScope {
                source_path,
                task_ref: format!("{change_id}:{task_id}"),
                scenario_refs,
                scenario_refs_json,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn repair_followup_title(source_subtask_id: &str, scope: Option<&OpenSpecRepairScope>) -> String {
    let Some(scope) = scope else {
        return format!("address review findings for {source_subtask_id}");
    };
    let scenario_suffix = if scope.scenario_refs.is_empty() {
        "no scenario refs".to_owned()
    } else {
        scope
            .scenario_refs
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "repair review findings for {} scenarios {}",
        scope.task_ref, scenario_suffix
    )
}

/// Ensures the changes-requested and blocked reviews of the requested scope
/// have a repair follow-up, and returns the follow-up ids that were created or
/// revived.
///
/// `routing_key` bounds the automatic revival to one lane, and `meta_task_id`
/// to one meta task when given; `None` for the lane is the explicit
/// reconciliation command, whose contract is the whole store. A claim on a
/// lane never revives another lane's abandoned follow-up.
pub(crate) fn ensure_changes_requested_followup_blocks_tx(
    tx: &Transaction<'_>,
    created_by_session: &str,
    meta_task_id: Option<&str>,
    routing_key: Option<&str>,
    now: i64,
) -> Result<Vec<String>> {
    let mut revived_followup_subtask_ids =
        revive_abandoned_review_followups_tx(tx, meta_task_id, routing_key, now)?;
    let mut stmt = tx.prepare(
        r#"
        SELECT r.review_id
        FROM reviews r
        JOIN subtasks s ON s.subtask_id = r.subtask_id
        WHERE r.state = ?1
          AND r.verdict IN (?2, ?5)
          AND s.kind = ?3
          AND s.state IN (?4, ?6)
          AND NOT EXISTS (
              SELECT 1
              FROM review_followup_subtasks f
              WHERE f.review_id = r.review_id
          )
        ORDER BY r.updated_at ASC, r.created_at ASC
        "#,
    )?;
    let rows = stmt.query_map(
        params![
            review_state_name(ReviewState::Decided),
            review_verdict_name(ReviewVerdict::ChangesRequested),
            subtask_kind_name(SubtaskKind::Work),
            subtask_state_name(SubtaskState::ChangesRequested),
            review_verdict_name(ReviewVerdict::Blocked),
            subtask_state_name(SubtaskState::Blocked),
        ],
        |row| row.get::<_, String>(0),
    )?;
    let review_ids = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut followup_subtask_ids = Vec::new();
    for review_id in review_ids {
        let review = load_review_tx(tx, &review_id)?;
        let source_subtask = load_subtask_tx(tx, review.subtask_id())?;
        let findings_digest = review
            .findings_digest()
            .ok_or(CoveyError::IllegalTransition {
                from: review.state().into(),
                to: SubtaskState::Available.into(),
                object: ObjectType::Subtask,
            })?;
        let followup_subtask_id = create_review_followup_subtask_tx(
            tx,
            &source_subtask,
            review.artifact_digest(),
            findings_digest,
            created_by_session,
            review.review_id(),
            now,
        )?;
        followup_subtask_ids.push(followup_subtask_id.to_string());
    }
    revived_followup_subtask_ids.extend(followup_subtask_ids);
    Ok(revived_followup_subtask_ids)
}

/// Revives repair follow-ups that were abandoned without an artifact, inside
/// the requested scope only: a follow-up on `routing_key` when one is given,
/// and on `meta_task_id` when one is given.
///
/// No event is appended: no existing `EventType` describes a subtask returning
/// to `available`, and reusing a neighbouring kind would put a false action in
/// the audit log. The revived ids are returned to the caller, and each touched
/// meta task's derived state is refreshed so a task closed by its last settled
/// subtask reopens.
fn revive_abandoned_review_followups_tx(
    tx: &Transaction<'_>,
    meta_task_id: Option<&str>,
    routing_key: Option<&str>,
    now: i64,
) -> Result<Vec<String>> {
    let mut stmt = tx.prepare(
        r#"
        SELECT f.followup_subtask_id, followup.meta_task_id
        FROM reviews r
        JOIN subtasks source ON source.subtask_id = r.subtask_id
        JOIN review_followup_subtasks f ON f.review_id = r.review_id
        JOIN subtasks followup ON followup.subtask_id = f.followup_subtask_id
        WHERE r.state = ?1
          AND r.verdict IN (?2, ?3)
          AND source.kind = ?4
          AND source.state IN (?5, ?6)
          AND followup.kind = ?4
          AND followup.state = ?7
          AND followup.current_claim_id IS NULL
          AND followup.artifact_digest IS NULL
          AND (?8 IS NULL OR followup.routing_key = ?8)
          AND (?9 IS NULL OR followup.meta_task_id = ?9)
        ORDER BY followup.updated_at ASC, followup.subtask_id ASC
        "#,
    )?;
    let rows = stmt.query_map(
        params![
            review_state_name(ReviewState::Decided),
            review_verdict_name(ReviewVerdict::ChangesRequested),
            review_verdict_name(ReviewVerdict::Blocked),
            subtask_kind_name(SubtaskKind::Work),
            subtask_state_name(SubtaskState::ChangesRequested),
            subtask_state_name(SubtaskState::Blocked),
            subtask_state_name(SubtaskState::Abandoned),
            routing_key,
            meta_task_id,
        ],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    let candidates = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut revived_followup_subtask_ids = Vec::with_capacity(candidates.len());
    let mut refreshed_meta_task_ids = Vec::new();
    for (followup_subtask_id, followup_meta_task_id) in candidates {
        let updated = tx.execute(
            r#"
            UPDATE subtasks
            SET state = ?2, updated_at = ?3
            WHERE subtask_id = ?1
              AND state = ?4
              AND current_claim_id IS NULL
              AND artifact_digest IS NULL
            "#,
            params![
                followup_subtask_id,
                subtask_state_name(SubtaskState::Available),
                now,
                subtask_state_name(SubtaskState::Abandoned),
            ],
        )?;
        if updated != 1 {
            continue;
        }
        if !refreshed_meta_task_ids.contains(&followup_meta_task_id) {
            refresh_meta_task_state(tx, &followup_meta_task_id, now)?;
            refreshed_meta_task_ids.push(followup_meta_task_id);
        }
        revived_followup_subtask_ids.push(followup_subtask_id);
    }
    Ok(revived_followup_subtask_ids)
}

/// Supersedes every open review round of `work_subtask_id` that targets an
/// artifact other than `current_digest`.
///
/// A superseded round can never be decided, so each of its review subtasks is
/// detached from whatever claim, reservations, and session pointer it holds and
/// moved to `abandoned`; the review row itself moves to `superseded`. The work
/// subtask's meta task state is refreshed once at the end.
fn supersede_open_reviews_tx(
    tx: &Transaction<'_>,
    work_subtask_id: &str,
    work_meta_task_id: &crate::model::MetaTaskId,
    current_digest: &str,
    now: i64,
) -> Result<()> {
    let mut statement = tx.prepare(
        r#"
        SELECT review_subtask_id
        FROM reviews
        WHERE subtask_id = ?1
          AND artifact_digest != ?2
          AND state IN (?3, ?4)
        ORDER BY created_at ASC, review_id ASC
        "#,
    )?;
    let review_subtask_ids = statement
        .query_map(
            params![
                work_subtask_id,
                current_digest,
                review_state_name(ReviewState::Requested),
                review_state_name(ReviewState::InProgress),
            ],
            |row| row.get::<_, String>(0),
        )?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(statement);
    if review_subtask_ids.is_empty() {
        return Ok(());
    }

    for review_subtask_id in review_subtask_ids {
        let review_subtask = load_subtask_tx(tx, &review_subtask_id)?;
        ensure_transition(
            review_subtask.state(),
            SubtaskState::Abandoned,
            ObjectType::Subtask,
            matches!(
                review_subtask.state(),
                SubtaskState::Available | SubtaskState::Claimed | SubtaskState::InProgress
            ),
        )?;
        detach_subtask_claim_and_reservations_tx(
            tx,
            &review_subtask_id,
            ClaimState::Released,
            now,
        )?;
        let superseded = tx.execute(
            "UPDATE reviews SET state = ?2, updated_at = ?3 WHERE review_subtask_id = ?1 AND state IN (?4, ?5)",
            params![
                review_subtask_id,
                review_state_name(ReviewState::Superseded),
                now,
                review_state_name(ReviewState::Requested),
                review_state_name(ReviewState::InProgress),
            ],
        )?;
        if superseded != 1 {
            return Err(CoveyError::IllegalTransition {
                from: ReviewState::Requested.into(),
                to: ReviewState::Superseded.into(),
                object: ObjectType::Review,
            });
        }
        let abandoned = tx.execute(
            "UPDATE subtasks SET state = ?2, current_claim_id = NULL, updated_at = ?3 WHERE subtask_id = ?1 AND state = ?4",
            params![
                review_subtask_id,
                subtask_state_name(SubtaskState::Abandoned),
                now,
                subtask_state_name(review_subtask.state()),
            ],
        )?;
        if abandoned != 1 {
            return Err(CoveyError::IllegalTransition {
                from: review_subtask.state().into(),
                to: SubtaskState::Abandoned.into(),
                object: ObjectType::Subtask,
            });
        }
    }
    refresh_meta_task_state(tx, work_meta_task_id.as_str(), now)
}
