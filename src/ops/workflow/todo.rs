use std::{collections::HashMap, time::Instant};

use rusqlite::{Transaction, params};

use crate::{
    Covey,
    error::{CoveyError, Result},
    model::{
        CompletionPolicy, CoveyTypeValidationError, CreateSubtaskRequest, EventType, MetaTaskState,
        ObjectType, ReopenMetaTaskReq, ReopenSubtaskReq, RetireSubtaskReq, SessionRole,
        SubmittedSubtask, SubtaskId, SubtaskKind, SubtaskPriority, SubtaskState, SubtaskView,
        SyncSubtasksReq, SyncSubtasksResult, TimestampMs, UpdateSubtaskReq, subtask_state_name,
    },
    ops::{
        meta_task::{ensure_meta_task_direct_only_tx, reopen_meta_task_tx},
        workflow::create_work_subtask_tx,
    },
    queries::{load_meta_task_tx, load_subtask_tx, load_subtasks_for_meta_task_tx},
    store::{append_session_event, refresh_meta_task_state},
    validators::{MAX_OBJECT_ID_LEN, ensure_length, ensure_transition, require_role},
};

const fn is_open_direct_state(state: SubtaskState) -> bool {
    matches!(
        state,
        SubtaskState::Available
            | SubtaskState::Claimed
            | SubtaskState::InProgress
            | SubtaskState::Blocked
    )
}

const fn is_reopenable_direct_state(state: SubtaskState) -> bool {
    matches!(
        state,
        SubtaskState::Completed | SubtaskState::Abandoned | SubtaskState::Failed
    )
}

impl Covey {
    /// Updates the title and/or priority of an open `direct` work subtask.
    ///
    /// Governed (`reviewed` / `canonical_apply`) subtasks, non-work subtasks,
    /// and settled subtasks are refused. Appends one `subtask_updated` event.
    pub fn update_subtask(&self, req: UpdateSubtaskReq) -> Result<SubtaskView> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "update_subtask",
                &req.idempotency_key,
                &req,
                TimestampMs::parse(now)?,
                || update_subtask_tx(tx, &req, now),
            )?;
            let row = load_subtask_tx(tx, req.subtask_id.as_str())?;
            SubtaskView::try_from(row).map_err(CoveyError::from)
        });
        self.log_operation(
            "update_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("subtask:{}", req.subtask_id)],
        );
        result
    }

    /// Reopens a settled `direct` work subtask (`completed`, `abandoned`, or
    /// `failed`) back to `available`, preserving all prior attempt receipts for
    /// audit.
    ///
    /// If the parent meta task is `completed` (and direct-only), it is
    /// automatically reopened to `active` in the same transaction. Cancelled
    /// parents and governed subtasks are refused.
    pub fn reopen_subtask(&self, req: ReopenSubtaskReq) -> Result<SubtaskView> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "reopen_subtask",
                &req.idempotency_key,
                &req,
                TimestampMs::parse(now)?,
                || reopen_subtask_tx(tx, &req, now),
            )?;
            let row = load_subtask_tx(tx, req.subtask_id.as_str())?;
            SubtaskView::try_from(row).map_err(CoveyError::from)
        });
        self.log_operation(
            "reopen_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("subtask:{}", req.subtask_id)],
        );
        result
    }

    /// Synchronizes a meta task's open `direct` work subtasks to an ordered
    /// list of titles in one SQLite write transaction.
    ///
    /// Matching open subtasks are kept (and reprioritized/renamed if their
    /// order or title casing changed), missing titles are created before
    /// obsolete ones are retired so the parent never auto-completes mid-sync,
    /// and unmatched `available` unheld subtasks are retired to `abandoned`.
    /// Unmatched held subtasks are left untouched and reported in
    /// `skipped_held`. Retiring a prerequisite of retained nonterminal work
    /// rejects the whole sync, including cross-meta-task dependencies.
    pub fn sync_subtasks(&self, req: SyncSubtasksReq) -> Result<SyncSubtasksResult> {
        let started_at = Instant::now();
        let resolved = (&req, &self.workflow);
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "sync_subtasks",
                &req.idempotency_key,
                &resolved,
                TimestampMs::parse(now)?,
                || self.sync_subtasks_tx(tx, &req, now),
            )
        });
        self.log_operation(
            "sync_subtasks",
            req.session_token.as_str(),
            started_at,
            &result,
            |res| {
                let mut affected = vec![format!("meta_task:{}", res.meta_task_id)];
                for created in &res.created {
                    affected.push(format!("subtask:{}", created.subtask_id));
                }
                for updated in &res.updated {
                    affected.push(format!("subtask:{updated}"));
                }
                for retired in &res.retired {
                    affected.push(format!("subtask:{retired}"));
                }
                affected
            },
        );
        result
    }

    fn sync_subtasks_tx(
        &self,
        tx: &Transaction<'_>,
        req: &SyncSubtasksReq,
        now: i64,
    ) -> Result<SyncSubtasksResult> {
        require_role(tx, req.session_token.as_str(), &[SessionRole::Orchestrator])?;
        ensure_length("meta_task_id", req.meta_task_id.as_str(), MAX_OBJECT_ID_LEN)?;
        if req.titles.is_empty() {
            return Err(CoveyTypeValidationError::new(
                "titles",
                "at least one subtask title is required",
            )
            .into());
        }
        if self.workflow.completion_policy != CompletionPolicy::Direct {
            return Err(CoveyError::CompletionPolicyViolation {
                operation: "sync_subtasks".to_owned(),
                policy: self.workflow.completion_policy,
            });
        }

        let meta_task = load_meta_task_tx(tx, req.meta_task_id.as_str())?;
        let mut reopened = false;
        match meta_task.state() {
            MetaTaskState::Cancelled => {
                return Err(CoveyError::MetaTaskUnavailable {
                    meta_task_id: req.meta_task_id.to_string(),
                    state: MetaTaskState::Cancelled,
                });
            }
            MetaTaskState::Completed => {
                if !req.reopen {
                    return Err(CoveyError::MetaTaskUnavailable {
                        meta_task_id: req.meta_task_id.to_string(),
                        state: MetaTaskState::Completed,
                    });
                }
                let reopen_req = ReopenMetaTaskReq {
                    session_token: req.session_token.clone(),
                    meta_task_id: req.meta_task_id.clone(),
                    idempotency_key: req.idempotency_key.clone(),
                };
                reopen_meta_task_tx(tx, &reopen_req, MetaTaskState::Active, now)?;
                reopened = true;
            }
            MetaTaskState::Planning | MetaTaskState::Active => {}
        }

        let existing = load_subtasks_for_meta_task_tx(tx, req.meta_task_id.as_str())?;
        let mut open_direct = Vec::new();
        for row in existing {
            if !is_open_direct_state(row.state()) {
                continue;
            }
            if row.kind() != SubtaskKind::Work {
                return Err(CoveyError::ReviewKindMismatch);
            }
            if row.completion_policy() != CompletionPolicy::Direct {
                return Err(CoveyError::CompletionPolicyViolation {
                    operation: "sync_subtasks".to_owned(),
                    policy: row.completion_policy(),
                });
            }
            open_direct.push(row);
        }

        // Index open subtasks by normalized (lowercased) title in creation order
        // so duplicates pair deterministically.
        let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, row) in open_direct.iter().enumerate() {
            buckets
                .entry(row.title.as_str().to_lowercase())
                .or_default()
                .push(idx);
        }

        let mut matched = vec![false; open_direct.len()];
        let mut created = Vec::new();
        let mut updated = Vec::new();
        let mut kept = Vec::new();

        // Phase 1: keep/update matching items and create missing ones BEFORE
        // retiring obsolete items, so the meta task never empties mid-sync.
        for (position, desired_title) in req.titles.iter().enumerate() {
            let priority_raw = i64::try_from(position + 1).unwrap_or(1000).min(1000);
            let desired_priority = SubtaskPriority::parse(priority_raw)?;
            let key = desired_title.as_str().to_lowercase();
            let existing_idx = buckets
                .get_mut(&key)
                .and_then(|indices| (!indices.is_empty()).then(|| indices.remove(0)));

            if let Some(idx) = existing_idx {
                matched[idx] = true;
                let row = &open_direct[idx];
                let title_changed = row.title != *desired_title;
                let priority_changed = row.priority != desired_priority;
                if title_changed || priority_changed {
                    let mut upd = UpdateSubtaskReq {
                        session_token: req.session_token.clone(),
                        subtask_id: row.subtask_id.clone(),
                        title: title_changed.then(|| desired_title.clone()),
                        priority: priority_changed.then_some(desired_priority),
                        idempotency_key: req.idempotency_key.clone(),
                    };
                    if upd.is_empty() {
                        upd.priority = Some(desired_priority);
                    }
                    update_subtask_tx(tx, &upd, now)?;
                    updated.push(row.subtask_id.clone());
                } else {
                    kept.push(row.subtask_id.clone());
                }
            } else {
                let create_req = self.resolve_subtask_request(CreateSubtaskRequest {
                    session_token: req.session_token.clone(),
                    meta_task_id: req.meta_task_id.clone(),
                    subtask_id: None,
                    title: desired_title.clone(),
                    priority: desired_priority,
                    depends_on: Vec::new(),
                    idempotency_key: req.idempotency_key.clone(),
                });
                let subtask_id = create_work_subtask_tx(tx, &create_req, now)?;
                created.push(SubmittedSubtask {
                    subtask_id: SubtaskId::parse(subtask_id)?,
                    title: desired_title.clone(),
                });
            }
        }

        // Phase 2: retire dropped unclaimed `available` subtasks; report held
        // ones without breaking fenced ownership.
        let mut retired = Vec::new();
        let mut skipped_held = Vec::new();
        for (idx, row) in open_direct.iter().enumerate() {
            if matched[idx] {
                continue;
            }
            if row.state() == SubtaskState::Available && row.current_claim_id().is_none() {
                let retire_req = RetireSubtaskReq {
                    session_token: req.session_token.clone(),
                    subtask_id: row.subtask_id.clone(),
                    idempotency_key: req.idempotency_key.clone(),
                };
                let rows = tx.execute(
                    "UPDATE subtasks SET state = ?2, updated_at = ?3 WHERE subtask_id = ?1 AND state = ?4 AND current_claim_id IS NULL",
                    params![
                        row.subtask_id.as_str(),
                        subtask_state_name(SubtaskState::Abandoned),
                        now,
                        subtask_state_name(SubtaskState::Available),
                    ],
                )?;
                if rows == 1 {
                    append_session_event(
                        tx,
                        EventType::SubtaskRetired,
                        ObjectType::Subtask,
                        row.subtask_id.as_str(),
                        req.session_token.as_str(),
                        &retire_req,
                        now,
                    )?;
                    retired.push(row.subtask_id.clone());
                } else {
                    skipped_held.push(row.subtask_id.clone());
                }
            } else {
                skipped_held.push(row.subtask_id.clone());
            }
        }

        // Check the final plan so retiring an entire dependency chain remains valid.
        for prerequisite in &retired {
            super::lifecycle::ensure_retirement_dependencies(tx, prerequisite.as_str())?;
        }

        refresh_meta_task_state(tx, req.meta_task_id.as_str(), now)?;
        Ok(SyncSubtasksResult {
            meta_task_id: req.meta_task_id.clone(),
            reopened,
            created,
            updated,
            retired,
            kept,
            skipped_held,
        })
    }
}

fn update_subtask_tx(tx: &Transaction<'_>, req: &UpdateSubtaskReq, now: i64) -> Result<()> {
    require_role(tx, req.session_token.as_str(), &[SessionRole::Orchestrator])?;
    ensure_length("subtask_id", req.subtask_id.as_str(), MAX_OBJECT_ID_LEN)?;
    if req.is_empty() {
        return Err(CoveyTypeValidationError::new(
            "update",
            "at least one field change is required",
        )
        .into());
    }
    let subtask = load_subtask_tx(tx, req.subtask_id.as_str())?;
    if subtask.kind() != SubtaskKind::Work {
        return Err(CoveyError::ReviewKindMismatch);
    }
    if subtask.completion_policy() != CompletionPolicy::Direct {
        return Err(CoveyError::CompletionPolicyViolation {
            operation: "update_subtask".to_owned(),
            policy: subtask.completion_policy(),
        });
    }
    ensure_transition(
        subtask.state(),
        subtask.state(),
        ObjectType::Subtask,
        is_open_direct_state(subtask.state()),
    )?;

    let next_title = req.title.as_ref().unwrap_or(&subtask.title);
    let next_priority = req.priority.unwrap_or(subtask.priority);
    tx.execute(
        "UPDATE subtasks SET title = ?2, priority = ?3, updated_at = ?4 WHERE subtask_id = ?1",
        params![
            subtask.subtask_id.as_str(),
            next_title.as_str(),
            next_priority.get(),
            now,
        ],
    )?;
    append_session_event(
        tx,
        EventType::SubtaskUpdated,
        ObjectType::Subtask,
        subtask.subtask_id.as_str(),
        req.session_token.as_str(),
        req,
        now,
    )?;
    Ok(())
}

fn reopen_subtask_tx(tx: &Transaction<'_>, req: &ReopenSubtaskReq, now: i64) -> Result<()> {
    require_role(tx, req.session_token.as_str(), &[SessionRole::Orchestrator])?;
    ensure_length("subtask_id", req.subtask_id.as_str(), MAX_OBJECT_ID_LEN)?;
    let subtask = load_subtask_tx(tx, req.subtask_id.as_str())?;
    if subtask.kind() != SubtaskKind::Work {
        return Err(CoveyError::ReviewKindMismatch);
    }
    if subtask.completion_policy() != CompletionPolicy::Direct {
        return Err(CoveyError::CompletionPolicyViolation {
            operation: "reopen_subtask".to_owned(),
            policy: subtask.completion_policy(),
        });
    }
    ensure_transition(
        subtask.state(),
        SubtaskState::Available,
        ObjectType::Subtask,
        is_reopenable_direct_state(subtask.state()),
    )?;

    let parent = load_meta_task_tx(tx, subtask.meta_task_id.as_str())?;
    match parent.state() {
        MetaTaskState::Cancelled => {
            return Err(CoveyError::MetaTaskUnavailable {
                meta_task_id: subtask.meta_task_id.to_string(),
                state: MetaTaskState::Cancelled,
            });
        }
        MetaTaskState::Completed => {
            ensure_meta_task_direct_only_tx(tx, subtask.meta_task_id.as_str(), "reopen_subtask")?;
            let parent_reopen = ReopenMetaTaskReq {
                session_token: req.session_token.clone(),
                meta_task_id: subtask.meta_task_id.clone(),
                idempotency_key: req.idempotency_key.clone(),
            };
            reopen_meta_task_tx(tx, &parent_reopen, MetaTaskState::Active, now)?;
        }
        MetaTaskState::Planning | MetaTaskState::Active => {}
    }

    let updated = tx.execute(
        r#"
        UPDATE subtasks
        SET state = ?2, current_claim_id = NULL, updated_at = ?3
        WHERE subtask_id = ?1 AND state IN ('completed', 'abandoned', 'failed')
        "#,
        params![
            subtask.subtask_id.as_str(),
            subtask_state_name(SubtaskState::Available),
            now,
        ],
    )?;
    if updated != 1 {
        return Err(CoveyError::IllegalTransition {
            from: subtask.state().into(),
            to: SubtaskState::Available.into(),
            object: ObjectType::Subtask,
        });
    }
    refresh_meta_task_state(tx, subtask.meta_task_id.as_str(), now)?;
    append_session_event(
        tx,
        EventType::SubtaskReopened,
        ObjectType::Subtask,
        subtask.subtask_id.as_str(),
        req.session_token.as_str(),
        req,
        now,
    )?;
    Ok(())
}
