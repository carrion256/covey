use std::{str::FromStr, time::Instant};

use rusqlite::{OptionalExtension, params};

use crate::{
    Covey,
    error::{CoveyError, Result},
    model::{
        Claim, ClaimState, EventType, ExitSessionReq, HeartbeatReq, ObjectType,
        RecordRuntimeAttestationReq, RegisterSessionReq, RuntimeAttestation, SessionEnsured,
        SessionHandle, SessionRole, SessionState, SubtaskState, TimestampMs, claim_state_name,
        session_state_name, subtask_state_name,
    },
    queries::{load_runtime_attestation_tx, load_session_tx, load_subtask_tx},
    schema::advance_lease_clock,
    store::{append_session_event, reset_in_progress_review_for_expired_claim},
    validators::{
        MAX_AGENT_ID_LEN, MAX_RUNTIME_FIELD_LEN, close_claim_and_detach, ensure_length,
        ensure_non_empty, ensure_transition, require_active_session, require_session,
    },
};

const fn session_role_name(role: SessionRole) -> &'static str {
    match role {
        SessionRole::Executor => "executor",
        SessionRole::Orchestrator => "orchestrator",
        SessionRole::ApplyGate => "apply_gate",
        SessionRole::Reviewer => "reviewer",
    }
}

impl Covey {
    /// Registers a new session for a principal in one role.
    ///
    /// A principal holds at most one active session per role. A registration in
    /// a role it already holds is refused with
    /// [`CoveyError::SessionAlreadyActive`]; its sessions in other roles do not
    /// count. Repeating a request with its idempotency key returns the session
    /// that request registered.
    pub fn register_session(&self, req: RegisterSessionReq) -> Result<SessionHandle> {
        ensure_length(
            "agent_principal_id",
            &req.agent_principal_id,
            MAX_AGENT_ID_LEN,
        )?;
        ensure_length(
            "agent_instance_id",
            &req.agent_instance_id,
            MAX_AGENT_ID_LEN,
        )?;
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| register_session_in_tx(tx, &req, now));
        self.log_operation(
            "register_session",
            req.agent_principal_id.as_str(),
            started_at,
            &result,
            |handle| vec![format!("session:{}", handle.session_token)],
        );
        result
    }

    /// Ensures the principal holds an active session in the requested role.
    ///
    /// An active session of `req.agent_principal_id` in `req.role` is returned
    /// untouched, whatever instance identity it carries, and nothing is written.
    /// Otherwise one is registered — the rows [`Covey::register_session`] writes,
    /// its heartbeat included — and reported as `registered: true`. Sessions the
    /// principal holds in other roles do not affect the outcome.
    ///
    /// The lookup and the registration run in one immediate transaction under
    /// the store's rule of one active session per principal and role, and no
    /// idempotency record is kept or replayed here: the session returned is
    /// `active` at the moment it is returned, so a repeated call under a key
    /// that already registered a session cannot hand back one that has exited.
    pub fn ensure_session(&self, req: RegisterSessionReq) -> Result<SessionEnsured> {
        ensure_length(
            "agent_principal_id",
            &req.agent_principal_id,
            MAX_AGENT_ID_LEN,
        )?;
        ensure_length(
            "agent_instance_id",
            &req.agent_instance_id,
            MAX_AGENT_ID_LEN,
        )?;
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            match active_session_for_principal_tx(tx, req.agent_principal_id.as_str(), req.role)? {
                Some(session) => Ok(SessionEnsured {
                    session,
                    registered: false,
                }),
                None => register_session_rows_in_tx(tx, &req, now).map(|session| SessionEnsured {
                    session,
                    registered: true,
                }),
            }
        });
        self.log_operation(
            "ensure_session",
            req.agent_principal_id.as_str(),
            started_at,
            &result,
            |ensured| vec![format!("session:{}", ensured.session.session_token)],
        );
        result
    }

    /// Records runtime identity evidence for an active session.
    pub fn record_runtime_attestation(
        &self,
        req: RecordRuntimeAttestationReq,
    ) -> Result<RuntimeAttestation> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                &req.session_token,
                "record_runtime_attestation",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = require_active_session(tx, &req.session_token)?;
                    validate_runtime_attestation_req(&req, &session.session_token)?;
                    let attestation = RuntimeAttestation::try_from_parts(
                        session.session_token,
                        session.agent_principal_id,
                        session.agent_instance_id,
                        session.role,
                        req.provider.clone(),
                        req.model.clone(),
                        req.provider_run_id().to_owned(),
                        req.provider_run_id_issuer().to_owned(),
                        req.process_id().map(str::to_owned),
                        req.container_id().map(str::to_owned),
                        req.command_transcript_digest.clone(),
                        req.started_at(),
                        req.ended_at(),
                        TimestampMs::parse(now).expect("wall clock timestamps are non-negative"),
                    )
                    .map_err(|reason| {
                        CoveyError::InvalidRuntimeAttestation {
                            session_token: req.session_token.clone(),
                            reason,
                        }
                    })?;
                    tx.execute(
                        r#"
                        INSERT INTO runtime_attestations (
                            session_token, agent_principal_id, agent_instance_id, role,
                            provider, model, provider_run_id, provider_run_id_issuer,
                            process_id, container_id,
                            command_transcript_digest, started_at, ended_at, recorded_at
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                        "#,
                        params![
                            attestation.session_token.as_str(),
                            attestation.agent_principal_id.as_str(),
                            attestation.agent_instance_id.as_str(),
                            session_role_name(attestation.role),
                            attestation.provider.as_str(),
                            attestation.model.as_str(),
                            attestation
                                .provider_run_id()
                                .expect("new attestations include provider run id"),
                            attestation
                                .provider_run_id_issuer()
                                .expect("new attestations include provider run issuer"),
                            attestation.process_id(),
                            attestation.container_id(),
                            attestation.command_transcript_digest.as_str(),
                            attestation.started_at(),
                            attestation.ended_at(),
                            attestation.recorded_at(),
                        ],
                    )?;
                    append_session_event(
                        tx,
                        EventType::RuntimeAttestationRecorded,
                        ObjectType::RuntimeAttestation,
                        &req.session_token,
                        &req.session_token,
                        &req,
                        now,
                    )?;
                    Ok(attestation)
                },
            )
        });
        self.log_operation(
            "record_runtime_attestation",
            &req.session_token,
            started_at,
            &result,
            |attestation| vec![format!("session:{}", attestation.session_token)],
        );
        result
    }

    /// Loads runtime identity evidence for a session.
    pub fn runtime_attestation(&self, session_token: &str) -> Result<RuntimeAttestation> {
        let started_at = Instant::now();
        let result = self.with_read_tx(|tx| load_runtime_attestation_tx(tx, session_token));
        self.log_operation(
            "runtime_attestation",
            session_token,
            started_at,
            &result,
            |attestation| vec![format!("session:{}", attestation.session_token)],
        );
        result
    }

    /// Records a heartbeat for an already-active session.
    ///
    /// The heartbeat itself, and the lease extension that goes with it, is the
    /// liveness update every successful session mutation gets; this call adds
    /// the `session_heartbeat` event for a session with nothing else to say.
    pub fn heartbeat(&self, req: HeartbeatReq) -> Result<()> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "heartbeat",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = require_session(tx, req.session_token.as_str())?;
                    ensure_transition(
                        session.state(),
                        SessionState::Active,
                        ObjectType::Session,
                        session.state() == SessionState::Active,
                    )?;
                    append_session_event(
                        tx,
                        EventType::SessionHeartbeat,
                        ObjectType::Session,
                        req.session_token.as_str(),
                        req.session_token.as_str(),
                        &req,
                        now,
                    )?;
                    Ok(())
                },
            )
        });
        self.log_operation(
            "heartbeat",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("session:{}", req.session_token)],
        );
        result
    }

    /// Marks a session as exited without deleting its historical record.
    pub fn exit_session(&self, req: ExitSessionReq) -> Result<()> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "exit_session",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = require_session(tx, req.session_token.as_str())?;
                    ensure_transition(
                        session.state(),
                        SessionState::Exited,
                        ObjectType::Session,
                        matches!(session.state(), SessionState::Active | SessionState::Stale),
                    )?;
                    let updated = tx.execute(
                        "UPDATE sessions SET state = ?2, active_subtask_id = NULL, updated_at = ?3 WHERE session_token = ?1 AND state IN (?4, ?5)",
                        params![
                            req.session_token.as_str(),
                            session_state_name(SessionState::Exited),
                            now,
                            session_state_name(SessionState::Active),
                            session_state_name(SessionState::Stale)
                        ],
                    )?;
                    if updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: session.state().into(),
                            to: SessionState::Exited.into(),
                            object: ObjectType::Session,
                        });
                    }
                    expire_held_claims_for_exited_session(tx, req.session_token.as_str(), now)?;
                    append_session_event(
                        tx,
                        EventType::SessionExited,
                        ObjectType::Session,
                        req.session_token.as_str(),
                        req.session_token.as_str(),
                        &req,
                        now,
                    )?;
                    Ok(())
                },
            )
        });
        self.log_operation(
            "exit_session",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("session:{}", req.session_token)],
        );
        result
    }

    /// Returns the current persisted status for a session.
    pub fn session_status(&self, session_token: &str) -> Result<crate::model::SessionStatus> {
        let started_at = Instant::now();
        let result = self.with_read_tx(|tx| {
            let session = load_session_tx(tx, session_token)?;
            let active_subtask = session
                .active_subtask_id()
                .map(|subtask_id| load_subtask_tx(tx, subtask_id))
                .transpose()?
                .map(crate::model::SubtaskView::try_from)
                .transpose()?;
            crate::model::SessionStatus::from_parts(session, active_subtask)
                .map_err(|reason| crate::CoveyError::InvalidObservabilityRow { reason })
        });
        self.log_operation(
            "session_status",
            session_token,
            started_at,
            &result,
            |status| vec![format!("session:{}", status.session().session_token)],
        );
        result
    }

    /// Returns the currently active session for a principal and role, when one exists.
    pub fn active_session_for_principal(
        &self,
        agent_principal_id: &str,
        role: crate::model::SessionRole,
    ) -> Result<Option<crate::model::SessionHandle>> {
        ensure_length("agent_principal_id", agent_principal_id, MAX_AGENT_ID_LEN)?;
        let started_at = Instant::now();
        let result =
            self.with_read_tx(|tx| active_session_for_principal_tx(tx, agent_principal_id, role));
        self.log_operation(
            "active_session_for_principal",
            agent_principal_id,
            started_at,
            &result,
            |handle| {
                handle
                    .as_ref()
                    .map(|session| vec![format!("session:{}", session.session_token)])
                    .unwrap_or_default()
            },
        );
        result
    }
}

/// Registers a session and appends its registration event inside `tx`.
///
/// Shared by [`Covey::register_session`] and [`Covey::ensure_session`] so both
/// verbs write the same rows in the same order. An ensure calls this directly
/// rather than through the idempotency wrapper, so it never replays the stored
/// response of a registration whose session has since exited.
fn register_session_rows_in_tx(
    tx: &rusqlite::Transaction<'_>,
    req: &RegisterSessionReq,
    now: i64,
) -> Result<SessionHandle> {
    let lease_now = advance_lease_clock(tx, now)?;
    if active_session_for_principal_tx(tx, req.agent_principal_id.as_str(), req.role)?.is_some() {
        return Err(CoveyError::SessionAlreadyActive {
            agent_principal_id: req.agent_principal_id.as_str().to_owned(),
            role: req.role,
        });
    }
    let session_token = crate::model::make_id("session");
    tx.execute(
        r#"
        INSERT INTO sessions (
            session_token, agent_principal_id, agent_instance_id, role, state,
            active_subtask_id, last_heartbeat_at, last_heartbeat_tick, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?6, ?6)
        "#,
        params![
            session_token,
            req.agent_principal_id.as_str(),
            req.agent_instance_id.as_str(),
            session_role_name(req.role),
            session_state_name(SessionState::Active),
            now,
            lease_now,
        ],
    )?;
    let handle = SessionHandle::new(
        session_token,
        req.agent_principal_id.as_str().to_owned(),
        req.agent_instance_id.as_str().to_owned(),
        req.role,
    );
    crate::store::record_session_heartbeat(tx, handle.session_token.as_str(), now)?;
    append_session_event(
        tx,
        EventType::SessionRegistered,
        ObjectType::Session,
        handle.session_token.as_str(),
        handle.session_token.as_str(),
        &handle,
        now,
    )?;
    Ok(handle)
}

/// Registers a session once per `(principal, register_session, idempotency_key)`.
///
/// The idempotency actor is the principal, not the session token: a session
/// does not exist yet when the record is written. The store writes the new
/// session's heartbeat from [`register_session_rows_in_tx`].
fn register_session_in_tx(
    tx: &rusqlite::Transaction<'_>,
    req: &RegisterSessionReq,
    now: i64,
) -> Result<SessionHandle> {
    crate::store::with_idempotent_mutation(
        tx,
        req.agent_principal_id.as_str(),
        "register_session",
        &req.idempotency_key,
        req,
        TimestampMs::parse(now)?,
        || register_session_rows_in_tx(tx, req, now),
    )
}

/// Loads the active session a principal holds in one role.
fn active_session_for_principal_tx(
    tx: &rusqlite::Transaction<'_>,
    agent_principal_id: &str,
    role: SessionRole,
) -> Result<Option<SessionHandle>> {
    tx.query_row(
        r#"
        SELECT session_token, agent_principal_id, agent_instance_id, role
        FROM sessions
        WHERE agent_principal_id = ?1 AND role = ?2 AND state = ?3
        "#,
        params![
            agent_principal_id,
            session_role_name(role),
            session_state_name(SessionState::Active)
        ],
        session_handle_from_row,
    )
    .optional()
    .map_err(Into::into)
}

fn session_handle_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionHandle> {
    SessionHandle::try_from_raw_parts(
        row.get::<_, String>(0)?,
        row.get::<_, String>(1)?,
        row.get::<_, String>(2)?,
        SessionRole::from_str(&row.get::<_, String>(3)?).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
        })?,
    )
    .map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
    })
}

fn expire_held_claims_for_exited_session(
    tx: &rusqlite::Transaction<'_>,
    session_token: &str,
    now: i64,
) -> Result<()> {
    let mut stmt = tx.prepare(
        r#"
        SELECT claim_id, subtask_id, owner_session_token, fence_seq, lease_deadline, state, created_at, updated_at
        FROM claims
        WHERE owner_session_token = ?1
          AND state = ?2
        ORDER BY created_at ASC, claim_id ASC
        "#,
    )?;
    let rows = stmt.query_map(
        params![session_token, claim_state_name(ClaimState::Held)],
        |row| {
            Claim::try_from_parts(
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                ClaimState::Held,
                row.get(6)?,
                row.get(7)?,
            )
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
                )
            })
        },
    )?;
    let claims = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    for claim in &claims {
        close_claim_and_detach(tx, claim, ClaimState::Expired, now)?;
        reset_in_progress_review_for_expired_claim(tx, &claim.subtask_id, now)?;
        tx.execute(
            "UPDATE subtasks SET current_claim_id = NULL, state = CASE WHEN state IN (?3, ?4) THEN ?5 ELSE state END, updated_at = ?6 WHERE subtask_id = ?1 AND current_claim_id = ?2",
            params![
                claim.subtask_id,
                claim.claim_id,
                subtask_state_name(SubtaskState::Claimed),
                subtask_state_name(SubtaskState::InProgress),
                subtask_state_name(SubtaskState::Available),
                now
            ],
        )?;
    }

    Ok(())
}

fn validate_runtime_attestation_req(
    req: &RecordRuntimeAttestationReq,
    session_token: &crate::model::SessionToken,
) -> Result<()> {
    ensure_length("provider", &req.provider, MAX_RUNTIME_FIELD_LEN)?;
    ensure_length("model", &req.model, MAX_RUNTIME_FIELD_LEN)?;
    ensure_length(
        "provider_run_id",
        req.provider_run_id(),
        MAX_RUNTIME_FIELD_LEN,
    )?;
    ensure_length(
        "provider_run_id_issuer",
        req.provider_run_id_issuer(),
        MAX_RUNTIME_FIELD_LEN,
    )?;
    ensure_length(
        "command_transcript_digest",
        &req.command_transcript_digest,
        MAX_RUNTIME_FIELD_LEN,
    )?;
    ensure_non_empty("provider", &req.provider, session_token)?;
    ensure_non_empty("model", &req.model, session_token)?;
    ensure_non_empty("provider_run_id", req.provider_run_id(), session_token)?;
    ensure_non_empty(
        "provider_run_id_issuer",
        req.provider_run_id_issuer(),
        session_token,
    )?;
    ensure_non_empty(
        "command_transcript_digest",
        &req.command_transcript_digest,
        session_token,
    )?;
    if let Some(process_id) = req.process_id() {
        ensure_length("process_id", process_id, MAX_RUNTIME_FIELD_LEN)?;
        ensure_non_empty("process_id", process_id, session_token)?;
    }
    if let Some(container_id) = req.container_id() {
        ensure_length("container_id", container_id, MAX_RUNTIME_FIELD_LEN)?;
        ensure_non_empty("container_id", container_id, session_token)?;
    }
    if req.ended_at() < req.started_at() {
        return Err(CoveyError::InvalidRuntimeAttestation {
            session_token: session_token.clone(),
            reason: "ended_at must be greater than or equal to started_at".to_owned(),
        });
    }
    Ok(())
}
