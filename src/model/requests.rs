//! Wire request/response DTOs for the public Covey API.
//!
//! These structs preserve JSON-compatible wire shapes while parsing fields with
//! domain invariants into validated newtypes at the API boundary.

use std::collections::HashSet;

use derive_new::new;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{
    AgentInstanceId, AgentPrincipalId, ApplyGateBlockerEvidenceId, ApplyGateBlockerKind,
    ApplyGateBlockerReason, ApplyWorktreePath, ApplyWorktreeState, ArtifactDigest, ArtifactKind,
    ArtifactManifestPath, AttemptEvidenceDigest, AttemptFailureCode, AttemptSummary, BaseRev,
    ChangedPathsDigest, ClaimId, CommandTranscriptDigest, CompletionPolicy, ConflictId,
    ConflictResolutionState, CoveyTypeValidationError, DueDate, EvidencePolicy, FenceSeq,
    FindingsDigest, IdempotencyKey, LandedCommitOid, LeaseDeadlineMs, LeaseDurationMs,
    MetaTaskAnnotationKey, MetaTaskClosure, MetaTaskDedupeKey, MetaTaskId,
    MetaTaskSourceLinkOrigin, MetaTaskTitle, MetaTaskUrgency, ModelId,
    OpenSpecArchiveBlockedReason, OpenSpecArchiveStatusState, OpenSpecChangeId,
    OperatorBlockerEvidenceId, OperatorBlockerId, OperatorBlockerReason, OperatorBlockerTargetKind,
    PermissiveLandingReceiptDigest, PromptText, ProseApplyBlockerId, ProseTasksetId, ProviderId,
    ProviderRunId, ProviderRunIdIssuer, QueueId, RepoopsPath, ReservationId, ReservationScope,
    ReviewId, ReviewVerdict, RoutingKey, RuntimeContainerId, RuntimeProcessId, ScopeClass,
    SessionRole, SessionToken, SettlementReconcileEvidenceId, SettlementReconcileReason,
    SettlementTarget, SubtaskId, SubtaskPriority, SubtaskTitle, TimestampMs, VcsPacketStackEntryId,
    VcsPacketStackEntryState, VcsPrPublicationId, VcsPrPublicationKind, VcsPrPublicationStatus,
    VcsWorkspaceCleanliness, VcsWorkspaceId, VcsWorkspaceKind, VcsWorkspaceObservationReason,
    VcsWorkspacePath, VcsWorkspaceRef, VcsWorkspaceState, VerifierId,
};

fn parse_idempotency_key(
    value: impl Into<String>,
) -> Result<IdempotencyKey, CoveyTypeValidationError> {
    IdempotencyKey::parse(value.into())
}

/// Parses declared dependency ids, collapsing repeats while keeping first-seen
/// order so the same dependency set always yields the same request bytes (and
/// therefore the same idempotency request hash).
fn parse_subtask_dependency_ids(
    values: &[String],
) -> Result<Vec<SubtaskId>, CoveyTypeValidationError> {
    let mut parsed: Vec<SubtaskId> = Vec::with_capacity(values.len());
    for value in values {
        parsed.push(SubtaskId::parse(value.clone())?);
    }
    Ok(crate::validators::dedupe_subtask_dependencies(&parsed))
}

/// Request to record a prose-lane apply blocker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordProseApplyBlockerReq {
    pub session_token: SessionToken,
    pub blocker_id: ProseApplyBlockerId,
    pub taskset_id: ProseTasksetId,
    pub queue_id: Option<QueueId>,
    pub artifact_digest: Option<ArtifactDigest>,
    pub review_id: Option<ReviewId>,
    pub reason: PromptText,
    pub detail: PromptText,
    pub idempotency_key: IdempotencyKey,
}

impl RecordProseApplyBlockerReq {
    /// Builds a prose apply blocker request from raw scheduler values.
    ///
    /// # Errors
    ///
    /// Returns an error when any identifier, digest, or detail text is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        blocker_id: impl Into<String>,
        taskset_id: impl Into<String>,
        queue_id: Option<String>,
        artifact_digest: Option<String>,
        review_id: Option<String>,
        reason: impl Into<String>,
        detail: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            blocker_id: ProseApplyBlockerId::parse(blocker_id.into())?,
            taskset_id: ProseTasksetId::parse(taskset_id.into())?,
            queue_id: queue_id.map(QueueId::parse).transpose()?,
            artifact_digest: artifact_digest.map(ArtifactDigest::parse).transpose()?,
            review_id: review_id.map(ReviewId::parse).transpose()?,
            reason: PromptText::parse(reason.into())?,
            detail: PromptText::parse(detail.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

fn parse_idempotency_key_string(value: impl Into<String>) -> Result<IdempotencyKey, String> {
    parse_idempotency_key(value).map_err(|err| err.to_string())
}

/// Request to register a session with immutable identity metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterSessionReq {
    pub agent_principal_id: AgentPrincipalId,
    pub agent_instance_id: AgentInstanceId,
    pub role: SessionRole,
    pub idempotency_key: IdempotencyKey,
}

impl RegisterSessionReq {
    /// Builds a registration request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when either agent identity is not token-shaped.
    pub fn try_from_raw_parts(
        agent_principal_id: impl Into<String>,
        agent_instance_id: impl Into<String>,
        role: SessionRole,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            agent_principal_id: AgentPrincipalId::parse(agent_principal_id.into())?,
            agent_instance_id: AgentInstanceId::parse(agent_instance_id.into())?,
            role,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Session identity returned after successful registration.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHandle {
    pub session_token: SessionToken,
    pub agent_principal_id: AgentPrincipalId,
    pub agent_instance_id: AgentInstanceId,
    pub role: SessionRole,
}

impl SessionHandle {
    /// Builds a session handle from unvalidated scalar values.
    ///
    /// # Panics
    ///
    /// Panics if any identity field is not token-shaped. Use
    /// [`SessionHandle::try_from_raw_parts`] when parsing untrusted input.
    pub fn new(
        session_token: impl Into<String>,
        agent_principal_id: impl Into<String>,
        agent_instance_id: impl Into<String>,
        role: SessionRole,
    ) -> Self {
        Self::try_from_raw_parts(session_token, agent_principal_id, agent_instance_id, role)
            .expect("session handle fields must be valid Covey identities")
    }

    /// Parses a session handle from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when any identity field is not token-shaped.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        agent_principal_id: impl Into<String>,
        agent_instance_id: impl Into<String>,
        role: SessionRole,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            agent_principal_id: AgentPrincipalId::parse(agent_principal_id.into())?,
            agent_instance_id: AgentInstanceId::parse(agent_instance_id.into())?,
            role,
        })
    }
}

/// Request to create a meta-task from operator intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitMetaTaskReq {
    pub session_token: SessionToken,
    pub prompt_text: PromptText,
    /// Optional intake source backlink written in the same transaction as the
    /// meta task. Absent links are omitted from the serialized request so the
    /// idempotency request hash of an unlinked submission stays unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_link: Option<MetaTaskSourceLinkDraft>,
    /// Optional one-line title recorded next to the prompt text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<MetaTaskTitle>,
    /// Optional declared urgency recorded next to the prompt text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub urgency: Option<MetaTaskUrgency>,
    /// Optional calendar due date recorded next to the prompt text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_on: Option<DueDate>,
    /// Optional dedupe key scoping this task to one submitting principal.
    ///
    /// A principal with an open task under the key receives that task instead
    /// of a second row. A closed task keeps its key and never matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<MetaTaskDedupeKey>,
    /// Tasks this submission replaces, in replacement order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<MetaTaskId>,
    /// Work subtasks filed together with the task, one per title, in order.
    /// An empty list stays out of the serialized request, so a submission
    /// without subtasks keeps its idempotency request hash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtask_titles: Vec<SubtaskTitle>,
    pub idempotency_key: IdempotencyKey,
}

impl SubmitMetaTaskReq {
    /// Builds a submit-meta-task request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or prompt text is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        prompt_text: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            prompt_text: PromptText::parse(prompt_text.into())?,
            source_link: None,
            title: None,
            urgency: None,
            due_on: None,
            dedupe_key: None,
            supersedes: Vec::new(),
            subtask_titles: Vec::new(),
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Attaches an intake source backlink to this submission request.
    ///
    /// The link participates in the idempotency request fingerprint, so the
    /// same key carrying a different link is reported as a conflict.
    #[must_use]
    pub fn with_source_link(mut self, source_link: MetaTaskSourceLinkDraft) -> Self {
        self.source_link = Some(source_link);
        self
    }

    /// Attaches a one-line title to this submission request.
    #[must_use]
    pub fn with_title(mut self, title: MetaTaskTitle) -> Self {
        self.title = Some(title);
        self
    }

    /// Attaches the declared urgency of this submission request.
    #[must_use]
    pub fn with_urgency(mut self, urgency: MetaTaskUrgency) -> Self {
        self.urgency = Some(urgency);
        self
    }

    /// Attaches the calendar due date of this submission request.
    #[must_use]
    pub fn with_due_on(mut self, due_on: DueDate) -> Self {
        self.due_on = Some(due_on);
        self
    }

    /// Attaches the dedupe key that scopes this submission to one principal.
    #[must_use]
    pub fn with_dedupe_key(mut self, dedupe_key: MetaTaskDedupeKey) -> Self {
        self.dedupe_key = Some(dedupe_key);
        self
    }

    /// Replaces the tasks this submission supersedes.
    ///
    /// First-seen order is kept and repeats are dropped, so one set of
    /// replacements always yields the same request bytes and therefore the
    /// same idempotency request hash.
    #[must_use]
    pub fn with_supersedes(mut self, supersedes: impl IntoIterator<Item = MetaTaskId>) -> Self {
        let mut ordered: Vec<MetaTaskId> = Vec::new();
        for meta_task_id in supersedes {
            if !ordered.contains(&meta_task_id) {
                ordered.push(meta_task_id);
            }
        }
        self.supersedes = ordered;
        self
    }

    /// Files one work subtask per title together with the task, in the given
    /// order. Each is resolved through the opened workflow profile, exactly as
    /// a profile-relative subtask creation request is.
    #[must_use]
    pub fn with_subtask_titles(mut self, titles: impl IntoIterator<Item = SubtaskTitle>) -> Self {
        self.subtask_titles = titles.into_iter().collect();
        self
    }
}

/// Request to attach an intake source backlink to an existing meta task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkMetaTaskSourceReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    pub source_link: MetaTaskSourceLinkDraft,
    pub idempotency_key: IdempotencyKey,
}

impl LinkMetaTaskSourceReq {
    /// Builds a link-source request from unvalidated scalar values.
    ///
    /// The link is recorded as a backfill, so `method` is required and names
    /// how the source was recovered.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, meta-task id, or any
    /// source-backlink field is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        thread_id: impl Into<String>,
        received_at: impl Into<String>,
        path: impl Into<String>,
        url: Option<String>,
        method: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            source_link: MetaTaskSourceLinkDraft::backfilled(
                thread_id,
                received_at,
                path,
                url,
                method,
            )?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// How a source backlink came to be attached to a meta task.
///
/// The `Backfilled` variant carries the recovery method, so a backfilled link
/// without a method and a submitted link carrying one cannot be constructed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaTaskSourceLinkProvenance {
    /// Written together with the meta task by the intake submission.
    Submitted,
    /// Attached later to an existing meta task, naming how it was recovered.
    Backfilled {
        /// How the source was recovered after the fact.
        method: String,
    },
}

impl MetaTaskSourceLinkProvenance {
    /// The provenance of a link written together with its meta task.
    #[must_use]
    pub const fn submitted() -> Self {
        Self::Submitted
    }

    /// Builds the provenance of a later backfill, validating the method.
    ///
    /// # Errors
    ///
    /// Returns an error when `method` is blank or oversized.
    pub fn backfilled(method: impl Into<String>) -> Result<Self, CoveyTypeValidationError> {
        let method = method.into();
        crate::validators::ensure_source_field(
            "method",
            &method,
            crate::validators::MAX_SOURCE_METHOD_LEN,
        )?;
        Ok(Self::Backfilled { method })
    }

    /// Returns the persisted origin of this provenance.
    #[must_use]
    pub const fn origin(&self) -> MetaTaskSourceLinkOrigin {
        match self {
            Self::Submitted => MetaTaskSourceLinkOrigin::Submitted,
            Self::Backfilled { .. } => MetaTaskSourceLinkOrigin::Backfilled,
        }
    }

    /// Returns the recovery method of a backfilled link.
    #[must_use]
    pub fn method(&self) -> Option<&str> {
        match self {
            Self::Submitted => None,
            Self::Backfilled { method } => Some(method.as_str()),
        }
    }
}

/// Validated source-backlink fields as supplied at the API boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaTaskSourceLinkDraft {
    thread_id: String,
    received_at: String,
    path: String,
    url: Option<String>,
    provenance: MetaTaskSourceLinkProvenance,
}

impl MetaTaskSourceLinkDraft {
    /// Builds a validated draft for the given provenance.
    ///
    /// # Errors
    ///
    /// Returns an error when any required field is blank or oversized, when
    /// `path` is not absolute, or when `url` is present but blank or oversized.
    pub fn try_from_raw_parts(
        thread_id: impl Into<String>,
        received_at: impl Into<String>,
        path: impl Into<String>,
        url: Option<String>,
        provenance: MetaTaskSourceLinkProvenance,
    ) -> Result<Self, CoveyTypeValidationError> {
        let thread_id = thread_id.into();
        let received_at = received_at.into();
        let path = path.into();
        crate::validators::ensure_source_field(
            "thread_id",
            &thread_id,
            crate::validators::MAX_SOURCE_THREAD_ID_LEN,
        )?;
        crate::validators::ensure_source_field(
            "received_at",
            &received_at,
            crate::validators::MAX_SOURCE_RECEIVED_AT_LEN,
        )?;
        crate::validators::ensure_source_path(&path)?;
        let url = match url {
            Some(url) => {
                crate::validators::ensure_source_field(
                    "url",
                    &url,
                    crate::validators::MAX_SOURCE_URL_LEN,
                )?;
                Some(url)
            }
            None => None,
        };
        Ok(Self {
            thread_id,
            received_at,
            path,
            url,
            provenance,
        })
    }

    /// Builds the draft of a link written together with its meta task.
    ///
    /// # Errors
    ///
    /// Returns an error when a source-backlink field is invalid.
    pub fn submitted(
        thread_id: impl Into<String>,
        received_at: impl Into<String>,
        path: impl Into<String>,
        url: Option<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Self::try_from_raw_parts(
            thread_id,
            received_at,
            path,
            url,
            MetaTaskSourceLinkProvenance::submitted(),
        )
    }

    /// Builds the draft of a link attached later to an existing meta task.
    ///
    /// # Errors
    ///
    /// Returns an error when a source-backlink field or the method is invalid.
    pub fn backfilled(
        thread_id: impl Into<String>,
        received_at: impl Into<String>,
        path: impl Into<String>,
        url: Option<String>,
        method: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Self::try_from_raw_parts(
            thread_id,
            received_at,
            path,
            url,
            MetaTaskSourceLinkProvenance::backfilled(method)?,
        )
    }

    /// Returns the originating thread identifier.
    #[must_use]
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// Returns the intake receipt stamp.
    #[must_use]
    pub fn received_at(&self) -> &str {
        &self.received_at
    }

    /// Returns the absolute source path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the optional source URL.
    #[must_use]
    pub const fn url(&self) -> Option<&String> {
        self.url.as_ref()
    }

    /// Returns the provenance carried by this draft.
    #[must_use]
    pub const fn provenance(&self) -> &MetaTaskSourceLinkProvenance {
        &self.provenance
    }

    /// Returns the persisted origin of this draft.
    #[must_use]
    pub const fn origin(&self) -> MetaTaskSourceLinkOrigin {
        self.provenance.origin()
    }

    /// Returns the recovery method of a backfilled draft.
    #[must_use]
    pub fn method(&self) -> Option<&str> {
        self.provenance.method()
    }
}

/// Request to cancel a meta-task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelMetaTaskReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    /// Typed reason this task is being cancelled; absent means `dropped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closure: Option<MetaTaskClosure>,
    pub idempotency_key: IdempotencyKey,
}

impl CancelMetaTaskReq {
    /// Builds a cancel-meta-task request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or meta-task id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            closure: None,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Records the typed reason this task is being cancelled.
    #[must_use]
    pub fn with_closure(mut self, closure: MetaTaskClosure) -> Self {
        self.closure = Some(closure);
        self
    }
}

/// Request to complete a meta-task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteMetaTaskReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    /// Typed reason the task finished; absent means `done`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closure: Option<MetaTaskClosure>,
    pub idempotency_key: IdempotencyKey,
}

impl CompleteMetaTaskReq {
    /// Builds a complete-meta-task request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or meta-task id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            closure: None,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Records the typed reason this task finished.
    #[must_use]
    pub fn with_closure(mut self, closure: MetaTaskClosure) -> Self {
        self.closure = Some(closure);
        self
    }
}

/// Trims one annotation value and rejects text the store cannot hold.
fn parse_annotation_text(
    field: &'static str,
    value: impl Into<String>,
) -> Result<String, CoveyTypeValidationError> {
    const MAX_ANNOTATION_TEXT_LEN: usize = 256;

    let raw = value.into();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoveyTypeValidationError::new(field, "must not be empty"));
    }
    if trimmed.len() > MAX_ANNOTATION_TEXT_LEN {
        return Err(CoveyTypeValidationError::new(field, "exceeds 256 bytes"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(CoveyTypeValidationError::new(
            field,
            "must not contain control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

/// One typed annotation value written to a meta task.
///
/// The variants mirror the closed annotation key set. The string variants are
/// trimmed and validated by their constructors, so a blank or oversized value
/// cannot be constructed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaTaskAnnotationValue {
    Verdict(String),
    Acked(bool),
    Tier(String),
    Entity(String),
}

impl MetaTaskAnnotationValue {
    /// Builds a `verdict` annotation value.
    ///
    /// # Errors
    ///
    /// Returns an error when the verdict is blank, oversized, or carries
    /// control characters.
    pub fn verdict(value: impl Into<String>) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self::Verdict(parse_annotation_text("verdict", value)?))
    }

    /// Builds an `acked` annotation value.
    #[must_use]
    pub const fn acked(value: bool) -> Self {
        Self::Acked(value)
    }

    /// Builds a `tier` annotation value.
    ///
    /// # Errors
    ///
    /// Returns an error when the tier is blank, oversized, or carries control
    /// characters.
    pub fn tier(value: impl Into<String>) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self::Tier(parse_annotation_text("tier", value)?))
    }

    /// Builds an `entity` annotation value.
    ///
    /// # Errors
    ///
    /// Returns an error when the entity is blank, oversized, or carries
    /// control characters.
    pub fn entity(value: impl Into<String>) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self::Entity(parse_annotation_text("entity", value)?))
    }

    /// Returns the annotation key this value writes.
    #[must_use]
    pub const fn key(&self) -> MetaTaskAnnotationKey {
        match self {
            Self::Verdict(_) => MetaTaskAnnotationKey::Verdict,
            Self::Acked(_) => MetaTaskAnnotationKey::Acked,
            Self::Tier(_) => MetaTaskAnnotationKey::Tier,
            Self::Entity(_) => MetaTaskAnnotationKey::Entity,
        }
    }
}

/// One annotation mutation: set a typed value or clear a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaTaskAnnotationChange {
    Set(MetaTaskAnnotationValue),
    Clear(MetaTaskAnnotationKey),
}

/// Request to annotate one meta task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotateMetaTaskReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    pub change: MetaTaskAnnotationChange,
    pub idempotency_key: IdempotencyKey,
}

impl AnnotateMetaTaskReq {
    /// Builds an annotate-meta-task request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or meta-task id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        change: MetaTaskAnnotationChange,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            change,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// One change to an optional tracking field: store a value or remove it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldChange<T> {
    Set(T),
    Clear,
}

/// Request to change the typed tracking fields of one meta task.
///
/// A field without a change keeps its stored value. A request must change at
/// least one field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateMetaTaskReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<FieldChange<MetaTaskTitle>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub urgency: Option<FieldChange<MetaTaskUrgency>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_on: Option<FieldChange<DueDate>>,
    pub idempotency_key: IdempotencyKey,
}

impl UpdateMetaTaskReq {
    /// Builds an update request from unvalidated scalar values. It changes
    /// nothing until a `with_*` setter adds a field change.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or meta-task id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            title: None,
            urgency: None,
            due_on: None,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Sets or clears the one-line title.
    #[must_use]
    pub fn with_title(mut self, change: FieldChange<MetaTaskTitle>) -> Self {
        self.title = Some(change);
        self
    }

    /// Sets or clears the declared urgency.
    #[must_use]
    pub fn with_urgency(mut self, change: FieldChange<MetaTaskUrgency>) -> Self {
        self.urgency = Some(change);
        self
    }

    /// Sets or clears the calendar due date.
    #[must_use]
    pub fn with_due_on(mut self, change: FieldChange<DueDate>) -> Self {
        self.due_on = Some(change);
        self
    }

    /// Returns whether the request changes at least one field.
    #[must_use]
    pub const fn has_changes(&self) -> bool {
        self.title.is_some() || self.urgency.is_some() || self.due_on.is_some()
    }
}

/// Request to heartbeat an active session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatReq {
    pub session_token: SessionToken,
    pub idempotency_key: IdempotencyKey,
}

impl HeartbeatReq {
    /// Builds a heartbeat request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to exit an active session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitSessionReq {
    pub session_token: SessionToken,
    pub idempotency_key: IdempotencyKey,
}

impl ExitSessionReq {
    /// Builds a session-exit request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to bind runtime identity evidence to a Covey session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRuntimeAttestationReq {
    pub session_token: SessionToken,
    pub provider: ProviderId,
    pub model: ModelId,
    provider_run_id: ProviderRunId,
    provider_run_id_issuer: ProviderRunIdIssuer,
    runtime_identity: RuntimeAttestationIdentityReq,
    pub command_transcript_digest: CommandTranscriptDigest,
    started_at: TimestampMs,
    ended_at: TimestampMs,
    pub idempotency_key: IdempotencyKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RuntimeAttestationIdentityReq {
    Process {
        process_id: RuntimeProcessId,
    },
    Container {
        container_id: RuntimeContainerId,
    },
    ProcessAndContainer {
        process_id: RuntimeProcessId,
        container_id: RuntimeContainerId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawRecordRuntimeAttestationReq {
    session_token: String,
    provider: String,
    model: String,
    provider_run_id: String,
    provider_run_id_issuer: String,
    process_id: Option<String>,
    container_id: Option<String>,
    command_transcript_digest: String,
    started_at: i64,
    ended_at: i64,
    idempotency_key: String,
}

impl RecordRuntimeAttestationReq {
    /// Builds a runtime attestation request from the retained flat identity shape.
    ///
    /// # Errors
    ///
    /// Returns an error unless at least one non-empty runtime identity field is present.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_parts(
        session_token: impl Into<String>,
        provider: impl Into<String>,
        model: impl Into<String>,
        provider_run_id: impl Into<String>,
        provider_run_id_issuer: impl Into<String>,
        process_id: Option<String>,
        container_id: Option<String>,
        command_transcript_digest: impl Into<String>,
        started_at: i64,
        ended_at: i64,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, String> {
        let runtime_identity =
            RuntimeAttestationIdentityReq::try_from_parts(process_id, container_id)?;
        let started_at = TimestampMs::parse(started_at).map_err(|err| err.to_string())?;
        let ended_at = TimestampMs::parse(ended_at).map_err(|err| err.to_string())?;
        if ended_at < started_at {
            return Err("ended_at must be greater than or equal to started_at".to_owned());
        }
        let provider_run_id = ProviderRunId::parse(provider_run_id.into())
            .map_err(runtime_text_error("provider_run_id"))?;
        let provider_run_id_issuer = ProviderRunIdIssuer::parse(provider_run_id_issuer.into())
            .map_err(runtime_text_error("provider_run_id_issuer"))?;
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())
                .map_err(|err| err.to_string())?,
            provider: ProviderId::parse(provider.into()).map_err(|err| err.to_string())?,
            model: ModelId::parse(model.into()).map_err(|err| err.to_string())?,
            provider_run_id,
            provider_run_id_issuer,
            runtime_identity,
            command_transcript_digest: CommandTranscriptDigest::parse(
                command_transcript_digest.into(),
            )
            .map_err(|err| err.to_string())?,
            started_at,
            ended_at,
            idempotency_key: parse_idempotency_key_string(idempotency_key)?,
        })
    }

    /// Returns the process identity, when present.
    #[must_use]
    pub fn process_id(&self) -> Option<&str> {
        self.runtime_identity.process_id()
    }

    /// Returns the container identity, when present.
    #[must_use]
    pub fn container_id(&self) -> Option<&str> {
        self.runtime_identity.container_id()
    }

    /// Returns the provider-specific runtime run identifier.
    #[must_use]
    pub fn provider_run_id(&self) -> &str {
        self.provider_run_id.as_str()
    }

    /// Returns the authority that issued the provider run identifier.
    #[must_use]
    pub fn provider_run_id_issuer(&self) -> &str {
        self.provider_run_id_issuer.as_str()
    }

    /// Returns the non-negative runtime start timestamp.
    #[must_use]
    pub const fn started_at(&self) -> TimestampMs {
        self.started_at
    }

    /// Returns the non-negative runtime end timestamp.
    #[must_use]
    pub const fn ended_at(&self) -> TimestampMs {
        self.ended_at
    }
}

impl RuntimeAttestationIdentityReq {
    fn try_from_parts(
        process_id: Option<String>,
        container_id: Option<String>,
    ) -> Result<Self, String> {
        Self::try_from_runtime_parts(
            parse_optional_runtime_process_id(process_id)?,
            parse_optional_runtime_container_id(container_id)?,
        )
    }

    fn process_id(&self) -> Option<&str> {
        match self {
            Self::Process { process_id } | Self::ProcessAndContainer { process_id, .. } => {
                Some(process_id.as_str())
            }
            Self::Container { .. } => None,
        }
    }

    fn container_id(&self) -> Option<&str> {
        match self {
            Self::Container { container_id } | Self::ProcessAndContainer { container_id, .. } => {
                Some(container_id.as_str())
            }
            Self::Process { .. } => None,
        }
    }
}

fn parse_optional_runtime_process_id(
    value: Option<String>,
) -> Result<Option<RuntimeProcessId>, String> {
    value
        .map(|value| RuntimeProcessId::parse(value).map_err(runtime_text_error("process_id")))
        .transpose()
}

fn parse_optional_runtime_container_id(
    value: Option<String>,
) -> Result<Option<RuntimeContainerId>, String> {
    value
        .map(|value| RuntimeContainerId::parse(value).map_err(runtime_text_error("container_id")))
        .transpose()
}

fn runtime_text_error(field: &'static str) -> impl Fn(CoveyTypeValidationError) -> String + Copy {
    move |err| format!("{field} {}", err.reason())
}

impl RuntimeAttestationIdentityReq {
    fn try_from_runtime_parts(
        process_id: Option<RuntimeProcessId>,
        container_id: Option<RuntimeContainerId>,
    ) -> Result<Self, String> {
        match (process_id, container_id) {
            (Some(process_id), Some(container_id)) => Ok(Self::ProcessAndContainer {
                process_id,
                container_id,
            }),
            (Some(process_id), None) => Ok(Self::Process { process_id }),
            (None, Some(container_id)) => Ok(Self::Container { container_id }),
            (None, None) => Err("process_id or container_id is required".to_owned()),
        }
    }
}

impl From<&RecordRuntimeAttestationReq> for RawRecordRuntimeAttestationReq {
    fn from(req: &RecordRuntimeAttestationReq) -> Self {
        Self {
            session_token: req.session_token.to_string(),
            provider: req.provider.to_string(),
            model: req.model.to_string(),
            provider_run_id: req.provider_run_id().to_owned(),
            provider_run_id_issuer: req.provider_run_id_issuer().to_owned(),
            process_id: req.process_id().map(str::to_owned),
            container_id: req.container_id().map(str::to_owned),
            command_transcript_digest: req.command_transcript_digest.to_string(),
            started_at: req.started_at().get(),
            ended_at: req.ended_at().get(),
            idempotency_key: req.idempotency_key.to_string(),
        }
    }
}

impl Serialize for RecordRuntimeAttestationReq {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        RawRecordRuntimeAttestationReq::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RecordRuntimeAttestationReq {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawRecordRuntimeAttestationReq::deserialize(deserializer)?;
        Self::try_from_parts(
            raw.session_token,
            raw.provider,
            raw.model,
            raw.provider_run_id,
            raw.provider_run_id_issuer,
            raw.process_id,
            raw.container_id,
            raw.command_transcript_digest,
            raw.started_at,
            raw.ended_at,
            raw.idempotency_key,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// Request to create a work subtask from orchestrator-owned input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSubtaskRequest {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    pub subtask_id: Option<SubtaskId>,
    pub title: SubtaskTitle,
    pub priority: SubtaskPriority,
    /// Subtasks that must reach their terminal state before this one may be
    /// claimed. Dependencies gate claiming only; they add no review or
    /// evidence requirement. An empty list stays out of the serialized
    /// request, so existing requests keep their idempotency request hash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<SubtaskId>,
    pub idempotency_key: IdempotencyKey,
}

impl CreateSubtaskRequest {
    /// Builds a subtask creation request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, meta-task id, optional subtask
    /// id, title, or priority is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        subtask_id: Option<String>,
        title: impl Into<String>,
        priority: i64,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            subtask_id: subtask_id.map(SubtaskId::parse).transpose()?,
            title: SubtaskTitle::parse(title.into())?,
            priority: SubtaskPriority::parse(priority)?,
            depends_on: Vec::new(),
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Declares the subtasks that must reach their terminal state before this
    /// one may be claimed, replacing any previously declared list.
    ///
    /// Repeats collapse in first-seen order. The dependency ids are validated
    /// here; whether each one exists, is not this subtask itself, and stays
    /// within the count limit is decided inside the creation transaction.
    ///
    /// # Errors
    ///
    /// Returns an error when a dependency id is not a valid subtask id.
    pub fn try_with_dependencies(
        mut self,
        depends_on: &[String],
    ) -> Result<Self, CoveyTypeValidationError> {
        self.depends_on = parse_subtask_dependency_ids(depends_on)?;
        Ok(self)
    }
}

/// Request to create work with an explicit completion policy and routing key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateWorkSubtaskReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    pub subtask_id: Option<SubtaskId>,
    pub title: SubtaskTitle,
    pub priority: SubtaskPriority,
    pub completion_policy: CompletionPolicy,
    pub routing_key: RoutingKey,
    /// Immutable direct-receipt requirement, optional for new requests.
    /// Older serialized requests without this field retain required evidence.
    #[serde(default = "super::records::default_evidence_policy")]
    pub evidence_policy: EvidencePolicy,
    /// Subtasks that must reach their terminal state before this one may be
    /// claimed. Dependencies gate claiming only; they add no review or
    /// evidence requirement. An empty list stays out of the serialized
    /// request, so existing requests keep their idempotency request hash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<SubtaskId>,
    pub idempotency_key: IdempotencyKey,
}

impl CreateWorkSubtaskReq {
    /// Builds an explicit work-subtask creation request from raw values.
    ///
    /// # Errors
    ///
    /// Returns an error when an identifier, title, priority, routing key, or
    /// idempotency key is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        subtask_id: Option<String>,
        title: impl Into<String>,
        priority: i64,
        completion_policy: CompletionPolicy,
        routing_key: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            subtask_id: subtask_id.map(SubtaskId::parse).transpose()?,
            title: SubtaskTitle::parse(title.into())?,
            priority: SubtaskPriority::parse(priority)?,
            completion_policy,
            routing_key: RoutingKey::parse(routing_key.into())?,
            evidence_policy: EvidencePolicy::Optional,
            depends_on: Vec::new(),
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Declares the subtasks that must reach their terminal state before this
    /// one may be claimed, replacing any previously declared list.
    ///
    /// Repeats collapse in first-seen order. The dependency ids are validated
    /// here; whether each one exists, is not this subtask itself, and stays
    /// within the count limit is decided inside the creation transaction.
    ///
    /// # Errors
    ///
    /// Returns an error when a dependency id is not a valid subtask id.
    pub fn try_with_dependencies(
        mut self,
        depends_on: &[String],
    ) -> Result<Self, CoveyTypeValidationError> {
        self.depends_on = parse_subtask_dependency_ids(depends_on)?;
        Ok(self)
    }
}

/// Request to claim the next available subtask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimNextReq {
    pub session_token: SessionToken,
    pub lease_duration_ms: LeaseDurationMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_task_id: Option<MetaTaskId>,
    /// Also starts the claimed subtask in the same transaction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start: bool,
    pub idempotency_key: IdempotencyKey,
}

impl ClaimNextReq {
    /// Builds a claim-next request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token is invalid or lease duration is
    /// not positive.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        lease_duration_ms: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            lease_duration_ms: LeaseDurationMs::parse(lease_duration_ms.into())?,
            meta_task_id: None,
            start: false,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Builds a claim-next request constrained to one meta-task.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, meta-task id, or lease
    /// duration is invalid.
    pub fn try_from_raw_parts_scoped(
        session_token: impl Into<String>,
        lease_duration_ms: impl Into<i64>,
        meta_task_id: Option<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            lease_duration_ms: LeaseDurationMs::parse(lease_duration_ms.into())?,
            meta_task_id: meta_task_id.map(MetaTaskId::parse).transpose()?,
            start: false,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Asks for the claimed subtask to be started in the same transaction.
    #[must_use]
    pub fn with_start(mut self, start: bool) -> Self {
        self.start = start;
        self
    }
}

/// Request to claim the next work subtask from one exact routing lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimNextRoutedReq {
    pub session_token: SessionToken,
    pub lease_duration_ms: LeaseDurationMs,
    pub routing_key: RoutingKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_task_id: Option<MetaTaskId>,
    /// Also starts the claimed subtask in the same transaction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start: bool,
    pub idempotency_key: IdempotencyKey,
}

impl ClaimNextRoutedReq {
    /// Builds a routed claim-next request from raw values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session, lease, routing key, optional meta
    /// task, or idempotency key is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        lease_duration_ms: impl Into<i64>,
        routing_key: impl Into<String>,
        meta_task_id: Option<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            lease_duration_ms: LeaseDurationMs::parse(lease_duration_ms.into())?,
            routing_key: RoutingKey::parse(routing_key.into())?,
            meta_task_id: meta_task_id.map(MetaTaskId::parse).transpose()?,
            start: false,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Asks for the claimed subtask to be started in the same transaction.
    #[must_use]
    pub fn with_start(mut self, start: bool) -> Self {
        self.start = start;
        self
    }
}

/// Request to claim a specific subtask by ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimSubtaskReq {
    pub session_token: SessionToken,
    pub subtask_id: SubtaskId,
    pub lease_duration_ms: LeaseDurationMs,
    /// Also starts the claimed subtask in the same transaction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start: bool,
    pub idempotency_key: IdempotencyKey,
}

impl ClaimSubtaskReq {
    /// Builds a claim-subtask request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, subtask id, or lease duration is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        subtask_id: impl Into<String>,
        lease_duration_ms: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            subtask_id: SubtaskId::parse(subtask_id.into())?,
            lease_duration_ms: LeaseDurationMs::parse(lease_duration_ms.into())?,
            start: false,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Asks for the claimed subtask to be started in the same transaction.
    #[must_use]
    pub fn with_start(mut self, start: bool) -> Self {
        self.start = start;
        self
    }
}

/// Claim token and lease metadata returned after a successful claim.
#[must_use]
#[allow(clippy::redundant_field_names)] // derive-new writes `field: field` in the generated `new`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, new)]
pub struct ClaimResult {
    pub claim_id: ClaimId,
    pub subtask_id: SubtaskId,
    pub fence_seq: FenceSeq,
    pub lease_deadline: LeaseDeadlineMs,
}

/// Request to start work on a claimed subtask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSubtaskReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub idempotency_key: IdempotencyKey,
}

impl StartSubtaskReq {
    /// Builds a start-subtask request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, claim id, or fence sequence is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to finish direct work with one immutable result digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishSubtaskReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub evidence_digest: Option<AttemptEvidenceDigest>,
    pub summary: AttemptSummary,
    pub idempotency_key: IdempotencyKey,
}

impl FinishSubtaskReq {
    /// Builds a direct finish request from raw values.
    ///
    /// # Errors
    ///
    /// Returns an error when any identity, digest, summary, or idempotency key
    /// is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        evidence_digest: Option<String>,
        summary: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            evidence_digest: evidence_digest
                .map(AttemptEvidenceDigest::parse)
                .transpose()?,
            summary: AttemptSummary::parse(summary.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record a retryable failure for the current attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrySubtaskReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub evidence_digest: Option<AttemptEvidenceDigest>,
    pub failure_code: AttemptFailureCode,
    pub summary: AttemptSummary,
    pub idempotency_key: IdempotencyKey,
}

impl RetrySubtaskReq {
    /// Builds a retryable-failure request from raw values.
    ///
    /// # Errors
    ///
    /// Returns an error when any identity, digest, failure code, summary, or
    /// idempotency key is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        evidence_digest: Option<String>,
        failure_code: impl Into<String>,
        summary: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            evidence_digest: evidence_digest
                .map(AttemptEvidenceDigest::parse)
                .transpose()?,
            failure_code: AttemptFailureCode::parse(failure_code.into())?,
            summary: AttemptSummary::parse(summary.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record a terminal failure for the current attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailSubtaskReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub evidence_digest: Option<AttemptEvidenceDigest>,
    pub failure_code: AttemptFailureCode,
    pub summary: AttemptSummary,
    pub idempotency_key: IdempotencyKey,
}

impl FailSubtaskReq {
    /// Builds a terminal-failure request from raw values.
    ///
    /// # Errors
    ///
    /// Returns an error when any identity, digest, failure code, summary, or
    /// idempotency key is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        evidence_digest: Option<String>,
        failure_code: impl Into<String>,
        summary: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            evidence_digest: evidence_digest
                .map(AttemptEvidenceDigest::parse)
                .transpose()?,
            failure_code: AttemptFailureCode::parse(failure_code.into())?,
            summary: AttemptSummary::parse(summary.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to abandon a claimed subtask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbandonSubtaskReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub idempotency_key: IdempotencyKey,
}

impl AbandonSubtaskReq {
    /// Builds an abandon-subtask request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, claim id, or fence sequence is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to retire an available subtask that no session holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireSubtaskReq {
    pub session_token: SessionToken,
    pub subtask_id: SubtaskId,
    pub idempotency_key: IdempotencyKey,
}

impl RetireSubtaskReq {
    /// Builds a retire-subtask request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or subtask id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        subtask_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            subtask_id: SubtaskId::parse(subtask_id.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to update the title or priority of an open `direct` work subtask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSubtaskReq {
    pub session_token: SessionToken,
    pub subtask_id: SubtaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<SubtaskTitle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<SubtaskPriority>,
    pub idempotency_key: IdempotencyKey,
}

impl UpdateSubtaskReq {
    /// Builds an empty update-subtask request; chain [`Self::with_title`] or
    /// [`Self::with_priority`] before submitting.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or subtask id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        subtask_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            subtask_id: SubtaskId::parse(subtask_id.into())?,
            title: None,
            priority: None,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Sets the new subtask title.
    #[must_use]
    pub fn with_title(mut self, title: SubtaskTitle) -> Self {
        self.title = Some(title);
        self
    }

    /// Sets the new subtask priority.
    #[must_use]
    pub const fn with_priority(mut self, priority: SubtaskPriority) -> Self {
        self.priority = Some(priority);
        self
    }

    /// True when the request changes neither title nor priority.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.title.is_none() && self.priority.is_none()
    }
}

/// Request to reopen a settled `direct` work subtask (`completed`, `abandoned`,
/// or `failed`) back to `available`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReopenSubtaskReq {
    pub session_token: SessionToken,
    pub subtask_id: SubtaskId,
    pub idempotency_key: IdempotencyKey,
}

impl ReopenSubtaskReq {
    /// Builds a reopen-subtask request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or subtask id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        subtask_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            subtask_id: SubtaskId::parse(subtask_id.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to reopen a `completed` direct-only meta task back to `planning`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReopenMetaTaskReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    pub idempotency_key: IdempotencyKey,
}

impl ReopenMetaTaskReq {
    /// Builds a reopen-meta-task request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or meta-task id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to synchronize a meta task's open `direct` work subtasks to an
/// ordered title list in one transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSubtasksReq {
    pub session_token: SessionToken,
    pub meta_task_id: MetaTaskId,
    pub titles: Vec<SubtaskTitle>,
    #[serde(default)]
    pub reopen: bool,
    pub idempotency_key: IdempotencyKey,
}

impl SyncSubtasksReq {
    /// Builds a sync-subtasks request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, meta-task id, or any title is
    /// invalid, or when `titles` is empty.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        meta_task_id: impl Into<String>,
        titles: Vec<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        if titles.is_empty() {
            return Err(CoveyTypeValidationError::new(
                "titles",
                "at least one subtask title is required",
            ));
        }
        let titles = titles
            .into_iter()
            .map(SubtaskTitle::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            meta_task_id: MetaTaskId::parse(meta_task_id.into())?,
            titles,
            reopen: false,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Reopens a `completed` direct-only meta task in the same transaction.
    #[must_use]
    pub const fn with_reopen(mut self, reopen: bool) -> Self {
        self.reopen = reopen;
        self
    }
}

/// Request to release a held claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseClaimReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub idempotency_key: IdempotencyKey,
}

impl ReleaseClaimReq {
    /// Builds a release-claim request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, claim id, or fence sequence is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to renew an active claim lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewClaimReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub extend_by_ms: LeaseDurationMs,
    pub idempotency_key: IdempotencyKey,
}

impl RenewClaimReq {
    /// Builds a renew-claim request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, claim id, fence sequence, or
    /// lease extension is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        extend_by_ms: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            extend_by_ms: LeaseDurationMs::parse(extend_by_ms.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to publish an immutable artifact for a work subtask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishArtifactReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub artifact_digest: ArtifactDigest,
    pub artifact_kind: ArtifactKind,
    pub base_rev: BaseRev,
    pub manifest_path: ArtifactManifestPath,
    pub changed_paths_digest: ChangedPathsDigest,
    pub idempotency_key: IdempotencyKey,
}

impl PublishArtifactReq {
    /// Builds an artifact publication request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, claim id, fence sequence,
    /// artifact digest, base revision, manifest path, or changed paths digest
    /// is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        artifact_digest: String,
        artifact_kind: ArtifactKind,
        base_rev: String,
        manifest_path: String,
        changed_paths_digest: String,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest)?,
            artifact_kind,
            base_rev: BaseRev::parse(base_rev)?,
            manifest_path: ArtifactManifestPath::parse(manifest_path)?,
            changed_paths_digest: ChangedPathsDigest::parse(changed_paths_digest)?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to create a review subtask for an exact artifact digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestReviewReq {
    pub session_token: SessionToken,
    pub subtask_id: SubtaskId,
    pub artifact_digest: ArtifactDigest,
    pub review_subtask_id: Option<SubtaskId>,
    pub priority: SubtaskPriority,
    pub idempotency_key: IdempotencyKey,
}

impl RequestReviewReq {
    /// Builds a review request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, work subtask id, artifact
    /// digest, explicit review subtask id, or priority is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        subtask_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        review_subtask_id: Option<String>,
        priority: i64,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, String> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())
                .map_err(|err| err.to_string())?,
            subtask_id: SubtaskId::parse(subtask_id.into()).map_err(|err| err.to_string())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())
                .map_err(|err| err.to_string())?,
            review_subtask_id: review_subtask_id
                .map(SubtaskId::parse)
                .transpose()
                .map_err(|err| err.to_string())?,
            priority: SubtaskPriority::parse(priority).map_err(|err| err.to_string())?,
            idempotency_key: parse_idempotency_key_string(idempotency_key)?,
        })
    }
}

/// Request to decide a review while holding the matching review-subtask claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideReviewReq {
    pub session_token: SessionToken,
    pub review_id: ReviewId,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub verdict: ReviewVerdict,
    pub findings_digest: FindingsDigest,
    pub idempotency_key: IdempotencyKey,
}

impl DecideReviewReq {
    /// Builds a review decision request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, review id, claim id, fence
    /// sequence, or findings digest is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        review_id: String,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        verdict: ReviewVerdict,
        findings_digest: String,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            review_id: ReviewId::parse(review_id)?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            verdict,
            findings_digest: FindingsDigest::parse(findings_digest)?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to enqueue an approved artifact for apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnqueueForApplyReq {
    pub session_token: SessionToken,
    pub artifact_digest: ArtifactDigest,
    pub subtask_id: SubtaskId,
    pub settlement_target: SettlementTarget,
    pub idempotency_key: IdempotencyKey,
}

impl EnqueueForApplyReq {
    /// Builds an apply-queue enqueue request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, artifact digest, or subtask id
    /// is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        artifact_digest: String,
        subtask_id: String,
        settlement_target: SettlementTarget,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest)?,
            subtask_id: SubtaskId::parse(subtask_id)?,
            settlement_target,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to reconcile approved work into the apply queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileApplyQueueReq {
    pub session_token: SessionToken,
    pub idempotency_key: IdempotencyKey,
}

impl ReconcileApplyQueueReq {
    /// Builds an apply-queue reconciliation request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or idempotency key is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to reconcile changes-requested reviews into repair follow-up subtasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileChangesRequestedFollowupsReq {
    pub session_token: SessionToken,
    pub idempotency_key: IdempotencyKey,
}

impl ReconcileChangesRequestedFollowupsReq {
    /// Builds a repair-follow-up reconciliation request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or idempotency key is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to atomically claim the next ready-queue item for apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimReadyQueueReq {
    pub session_token: SessionToken,
    pub lease_duration_ms: LeaseDurationMs,
    pub idempotency_key: IdempotencyKey,
}

impl ClaimReadyQueueReq {
    /// Builds a ready-queue claim request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token is invalid or the lease duration
    /// is not positive.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        lease_duration_ms: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            lease_duration_ms: LeaseDurationMs::parse(lease_duration_ms.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Claimed ready-queue item with apply fence and lease metadata.
#[must_use]
#[allow(clippy::redundant_field_names)] // derive-new writes `field: field` in the generated `new`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, new)]
pub struct ReadyQueueClaim {
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub subtask_id: SubtaskId,
    pub settlement_target: SettlementTarget,
    pub claim_fence_seq: FenceSeq,
    pub lease_deadline: LeaseDeadlineMs,
}

/// Request to mark a ready-queue item in flight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkInFlightReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub lease_duration_ms: LeaseDurationMs,
    pub idempotency_key: IdempotencyKey,
}

impl MarkInFlightReq {
    /// Builds a mark-in-flight request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, queue id, or lease duration is
    /// invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        lease_duration_ms: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            lease_duration_ms: LeaseDurationMs::parse(lease_duration_ms.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record an accepted verifier verdict for one apply attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordApplyVerificationReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub review_id: ReviewId,
    pub findings_digest: FindingsDigest,
    pub claim_fence_seq: FenceSeq,
    pub verifier: VerifierId,
    pub verdict_digest: ArtifactDigest,
    pub seal_digest: ArtifactDigest,
    pub idempotency_key: IdempotencyKey,
}

impl RecordApplyVerificationReq {
    /// Builds an apply-verification request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or any queue, artifact, review,
    /// findings, fence, verifier, or digest field is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        review_id: impl Into<String>,
        findings_digest: impl Into<String>,
        claim_fence_seq: impl Into<i64>,
        verifier: impl Into<String>,
        verdict_digest: impl Into<String>,
        seal_digest: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            review_id: ReviewId::parse(review_id.into())?,
            findings_digest: FindingsDigest::parse(findings_digest.into())?,
            claim_fence_seq: FenceSeq::parse(claim_fence_seq.into())?,
            verifier: VerifierId::parse(verifier.into())?,
            verdict_digest: ArtifactDigest::parse(verdict_digest.into())?,
            seal_digest: ArtifactDigest::parse(seal_digest.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record native apply-gate blocker evidence for the current attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordApplyGateBlockerReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub claim_fence_seq: FenceSeq,
    pub verifier: VerifierId,
    pub blocker_kind: ApplyGateBlockerKind,
    pub reason: ApplyGateBlockerReason,
    pub evidence_id: ApplyGateBlockerEvidenceId,
    pub idempotency_key: IdempotencyKey,
}

impl RecordApplyGateBlockerReq {
    /// Builds an apply-gate blocker evidence request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, queue id, artifact digest, fence,
    /// verifier, blocker reason, evidence id, or idempotency key is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        claim_fence_seq: impl Into<i64>,
        verifier: impl Into<String>,
        blocker_kind: ApplyGateBlockerKind,
        reason: impl Into<String>,
        evidence_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            claim_fence_seq: FenceSeq::parse(claim_fence_seq.into())?,
            verifier: VerifierId::parse(verifier.into())?,
            blocker_kind,
            reason: ApplyGateBlockerReason::parse(reason.into())?,
            evidence_id: ApplyGateBlockerEvidenceId::parse(evidence_id.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record Authority settlement reconcile evidence for one queue item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordSettlementReconcileBlockerReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub claim_fence_seq: FenceSeq,
    pub reconcile_reason: SettlementReconcileReason,
    pub authority_evidence_id: SettlementReconcileEvidenceId,
    pub idempotency_key: IdempotencyKey,
}

impl RecordSettlementReconcileBlockerReq {
    /// Builds a settlement reconcile blocker request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, queue id, artifact digest, fence,
    /// Authority evidence id, or idempotency key is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        claim_fence_seq: impl Into<i64>,
        reconcile_reason: SettlementReconcileReason,
        authority_evidence_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            claim_fence_seq: FenceSeq::parse(claim_fence_seq.into())?,
            reconcile_reason,
            authority_evidence_id: SettlementReconcileEvidenceId::parse(
                authority_evidence_id.into(),
            )?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record final landed commit receipt for an applied artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordLandingReceiptReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub claim_fence_seq: FenceSeq,
    pub target_ref: BaseRev,
    pub landed_commit_oid: LandedCommitOid,
}

impl RecordLandingReceiptReq {
    /// Builds a landing-receipt request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, queue id, artifact digest,
    /// fence, target ref, or commit oid is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        claim_fence_seq: impl Into<i64>,
        target_ref: impl Into<String>,
        landed_commit_oid: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            claim_fence_seq: FenceSeq::parse(claim_fence_seq.into())?,
            target_ref: BaseRev::parse(target_ref.into())?,
            landed_commit_oid: LandedCommitOid::parse(landed_commit_oid.into())?,
        })
    }
}

/// Request to record a reviewer-led permissive landing receipt.
///
/// This is audit evidence for permissive fleet mode. It does not represent an
/// Authority apply-gate settlement verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordPermissiveLandingReceiptReq {
    pub session_token: SessionToken,
    pub review_id: ReviewId,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub artifact_digest: ArtifactDigest,
    pub findings_digest: FindingsDigest,
    pub target_ref: BaseRev,
    pub landed_commit_oid: Option<LandedCommitOid>,
    pub receipt_digest: PermissiveLandingReceiptDigest,
    pub idempotency_key: IdempotencyKey,
}

impl RecordPermissiveLandingReceiptReq {
    /// Builds a permissive landing receipt request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when any identifier, digest, fence, ref, or optional
    /// landed commit oid is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        review_id: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        artifact_digest: impl Into<String>,
        findings_digest: impl Into<String>,
        target_ref: impl Into<String>,
        landed_commit_oid: Option<String>,
        receipt_digest: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            review_id: ReviewId::parse(review_id.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            findings_digest: FindingsDigest::parse(findings_digest.into())?,
            target_ref: BaseRev::parse(target_ref.into())?,
            landed_commit_oid: landed_commit_oid.map(LandedCommitOid::parse).transpose()?,
            receipt_digest: PermissiveLandingReceiptDigest::parse(receipt_digest.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to verify that a landing authorization is still backed by live Covey state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyLandingAuthorizationReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub review_id: ReviewId,
    pub findings_digest: FindingsDigest,
    pub claim_fence_seq: FenceSeq,
    pub verifier: VerifierId,
    pub verdict_digest: ArtifactDigest,
    pub seal_digest: ArtifactDigest,
}

impl VerifyLandingAuthorizationReq {
    /// Builds a landing-authorization request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or any queue, artifact, review,
    /// findings, fence, verifier, or digest field is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        review_id: impl Into<String>,
        findings_digest: impl Into<String>,
        claim_fence_seq: impl Into<i64>,
        verifier: impl Into<String>,
        verdict_digest: impl Into<String>,
        seal_digest: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            review_id: ReviewId::parse(review_id.into())?,
            findings_digest: FindingsDigest::parse(findings_digest.into())?,
            claim_fence_seq: FenceSeq::parse(claim_fence_seq.into())?,
            verifier: VerifierId::parse(verifier.into())?,
            verdict_digest: ArtifactDigest::parse(verdict_digest.into())?,
            seal_digest: ArtifactDigest::parse(seal_digest.into())?,
        })
    }
}

/// Request to mark an in-flight queue item applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkAppliedReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub claim_fence_seq: FenceSeq,
    pub idempotency_key: IdempotencyKey,
}

impl MarkAppliedReq {
    /// Builds a mark-applied request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, queue id, or fence sequence is
    /// invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        claim_fence_seq: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            claim_fence_seq: FenceSeq::parse(claim_fence_seq.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record an apply-gate-created worktree as lifecycle evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordApplyWorktreeReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub path: ApplyWorktreePath,
    pub idempotency_key: IdempotencyKey,
}

impl RecordApplyWorktreeReq {
    /// Builds an apply worktree registry request from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, queue id, artifact digest,
    /// worktree path, or idempotency key is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        path: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            path: ApplyWorktreePath::parse(path.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to advance a registered apply worktree lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkApplyWorktreeStateReq {
    pub session_token: SessionToken,
    pub path: ApplyWorktreePath,
    pub state: ApplyWorktreeState,
    pub idempotency_key: IdempotencyKey,
}

impl MarkApplyWorktreeStateReq {
    /// Builds a worktree lifecycle transition request from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, path, or idempotency key is
    /// invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        path: impl Into<String>,
        state: ApplyWorktreeState,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            path: ApplyWorktreePath::parse(path.into())?,
            state,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record or refresh a scheduler-created VCS workspace binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordVcsWorkspaceReq {
    pub session_token: SessionToken,
    pub workspace_id: VcsWorkspaceId,
    pub kind: VcsWorkspaceKind,
    pub path: VcsWorkspacePath,
    pub jj_workspace_name: Option<VcsWorkspaceRef>,
    pub claim_id: Option<ClaimId>,
    pub subtask_id: Option<SubtaskId>,
    pub openspec_change_id: Option<OpenSpecChangeId>,
    pub queue_id: Option<QueueId>,
    pub artifact_digest: Option<ArtifactDigest>,
    pub current_bookmark: Option<VcsWorkspaceRef>,
    pub current_change_id: Option<VcsWorkspaceRef>,
    pub current_commit_id: Option<VcsWorkspaceRef>,
    pub state: VcsWorkspaceState,
    pub last_cleanliness: VcsWorkspaceCleanliness,
    pub last_observed_reason: Option<VcsWorkspaceObservationReason>,
    pub idempotency_key: IdempotencyKey,
}

impl RecordVcsWorkspaceReq {
    /// Builds a VCS workspace registry request from raw scheduler values.
    ///
    /// # Errors
    ///
    /// Returns an error when identifiers, paths, refs, or evidence fields are
    /// invalid for Covey persistence.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        workspace_id: impl Into<String>,
        kind: VcsWorkspaceKind,
        path: impl Into<String>,
        jj_workspace_name: Option<String>,
        claim_id: Option<String>,
        subtask_id: Option<String>,
        openspec_change_id: Option<String>,
        queue_id: Option<String>,
        artifact_digest: Option<String>,
        current_bookmark: Option<String>,
        current_change_id: Option<String>,
        current_commit_id: Option<String>,
        state: VcsWorkspaceState,
        last_cleanliness: VcsWorkspaceCleanliness,
        last_observed_reason: Option<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            workspace_id: VcsWorkspaceId::parse(workspace_id.into())?,
            kind,
            path: VcsWorkspacePath::parse(path.into())?,
            jj_workspace_name: jj_workspace_name.map(VcsWorkspaceRef::parse).transpose()?,
            claim_id: claim_id.map(ClaimId::parse).transpose()?,
            subtask_id: subtask_id.map(SubtaskId::parse).transpose()?,
            openspec_change_id: openspec_change_id
                .map(OpenSpecChangeId::parse)
                .transpose()?,
            queue_id: queue_id.map(QueueId::parse).transpose()?,
            artifact_digest: artifact_digest.map(ArtifactDigest::parse).transpose()?,
            current_bookmark: current_bookmark.map(VcsWorkspaceRef::parse).transpose()?,
            current_change_id: current_change_id.map(VcsWorkspaceRef::parse).transpose()?,
            current_commit_id: current_commit_id.map(VcsWorkspaceRef::parse).transpose()?,
            state,
            last_cleanliness,
            last_observed_reason: last_observed_reason
                .map(VcsWorkspaceObservationReason::parse)
                .transpose()?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to update observed state for a registered VCS workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserveVcsWorkspaceReq {
    pub session_token: SessionToken,
    pub workspace_id: VcsWorkspaceId,
    pub state: VcsWorkspaceState,
    pub last_cleanliness: VcsWorkspaceCleanliness,
    pub last_observed_reason: Option<VcsWorkspaceObservationReason>,
    pub current_bookmark: Option<VcsWorkspaceRef>,
    pub current_change_id: Option<VcsWorkspaceRef>,
    pub current_commit_id: Option<VcsWorkspaceRef>,
    pub idempotency_key: IdempotencyKey,
}

impl ObserveVcsWorkspaceReq {
    /// Builds a VCS workspace observation request from raw scheduler values.
    ///
    /// # Errors
    ///
    /// Returns an error when identifiers, refs, or observation reason values
    /// are invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        workspace_id: impl Into<String>,
        state: VcsWorkspaceState,
        last_cleanliness: VcsWorkspaceCleanliness,
        last_observed_reason: Option<String>,
        current_bookmark: Option<String>,
        current_change_id: Option<String>,
        current_commit_id: Option<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            workspace_id: VcsWorkspaceId::parse(workspace_id.into())?,
            state,
            last_cleanliness,
            last_observed_reason: last_observed_reason
                .map(VcsWorkspaceObservationReason::parse)
                .transpose()?,
            current_bookmark: current_bookmark.map(VcsWorkspaceRef::parse).transpose()?,
            current_change_id: current_change_id.map(VcsWorkspaceRef::parse).transpose()?,
            current_commit_id: current_commit_id.map(VcsWorkspaceRef::parse).transpose()?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record one reviewed claim as a packet stack projection entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordVcsPacketStackEntryReq {
    pub session_token: SessionToken,
    pub stack_entry_id: VcsPacketStackEntryId,
    pub openspec_change_id: OpenSpecChangeId,
    pub packet_bookmark: VcsWorkspaceRef,
    pub claim_id: ClaimId,
    pub subtask_id: SubtaskId,
    pub artifact_digest: ArtifactDigest,
    pub review_id: ReviewId,
    pub findings_digest: FindingsDigest,
    pub claim_bookmark: VcsWorkspaceRef,
    pub claim_change_id: VcsWorkspaceRef,
    pub claim_commit_id: VcsWorkspaceRef,
    pub stack_position: i64,
    pub tree_equivalence_digest: Option<ArtifactDigest>,
    pub state: VcsPacketStackEntryState,
    pub idempotency_key: IdempotencyKey,
}

impl RecordVcsPacketStackEntryReq {
    /// Builds a packet stack entry request from raw scheduler projection facts.
    ///
    /// # Errors
    ///
    /// Returns an error when any typed id, digest, ref, or idempotency key is
    /// invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        stack_entry_id: impl Into<String>,
        openspec_change_id: impl Into<String>,
        packet_bookmark: impl Into<String>,
        claim_id: impl Into<String>,
        subtask_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        review_id: impl Into<String>,
        findings_digest: impl Into<String>,
        claim_bookmark: impl Into<String>,
        claim_change_id: impl Into<String>,
        claim_commit_id: impl Into<String>,
        stack_position: i64,
        tree_equivalence_digest: Option<String>,
        state: VcsPacketStackEntryState,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            stack_entry_id: VcsPacketStackEntryId::parse(stack_entry_id.into())?,
            openspec_change_id: OpenSpecChangeId::parse(openspec_change_id.into())?,
            packet_bookmark: VcsWorkspaceRef::parse(packet_bookmark.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            subtask_id: SubtaskId::parse(subtask_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            review_id: ReviewId::parse(review_id.into())?,
            findings_digest: FindingsDigest::parse(findings_digest.into())?,
            claim_bookmark: VcsWorkspaceRef::parse(claim_bookmark.into())?,
            claim_change_id: VcsWorkspaceRef::parse(claim_change_id.into())?,
            claim_commit_id: VcsWorkspaceRef::parse(claim_commit_id.into())?,
            stack_position,
            tree_equivalence_digest: tree_equivalence_digest
                .map(ArtifactDigest::parse)
                .transpose()?,
            state,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record a scheduler PR projection receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordVcsPrPublicationReq {
    pub session_token: SessionToken,
    pub publication_id: VcsPrPublicationId,
    pub kind: VcsPrPublicationKind,
    pub openspec_change_id: Option<OpenSpecChangeId>,
    pub claim_id: Option<ClaimId>,
    pub bookmark: VcsWorkspaceRef,
    pub head_commit_id: VcsWorkspaceRef,
    pub base_ref: VcsWorkspaceRef,
    pub pr_url: Option<VcsWorkspaceRef>,
    pub status: VcsPrPublicationStatus,
    pub blocker_reason: Option<VcsWorkspaceObservationReason>,
    pub idempotency_key: IdempotencyKey,
}

impl RecordVcsPrPublicationReq {
    /// Builds a PR publication receipt from raw scheduler projection facts.
    ///
    /// # Errors
    ///
    /// Returns an error when identifiers, refs, status fields, or the
    /// idempotency key are invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        publication_id: impl Into<String>,
        kind: VcsPrPublicationKind,
        openspec_change_id: Option<String>,
        claim_id: Option<String>,
        bookmark: impl Into<String>,
        head_commit_id: impl Into<String>,
        base_ref: impl Into<String>,
        pr_url: Option<String>,
        status: VcsPrPublicationStatus,
        blocker_reason: Option<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            publication_id: VcsPrPublicationId::parse(publication_id.into())?,
            kind,
            openspec_change_id: openspec_change_id
                .map(OpenSpecChangeId::parse)
                .transpose()?,
            claim_id: claim_id.map(ClaimId::parse).transpose()?,
            bookmark: VcsWorkspaceRef::parse(bookmark.into())?,
            head_commit_id: VcsWorkspaceRef::parse(head_commit_id.into())?,
            base_ref: VcsWorkspaceRef::parse(base_ref.into())?,
            pr_url: pr_url.map(VcsWorkspaceRef::parse).transpose()?,
            status,
            blocker_reason: blocker_reason
                .map(VcsWorkspaceObservationReason::parse)
                .transpose()?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record cleanup status for an applied OpenSpec-imported queue item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordOpenSpecArchiveStatusReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub artifact_digest: ArtifactDigest,
    pub openspec_change_id: OpenSpecChangeId,
    pub state: OpenSpecArchiveStatusState,
    pub blocked_reason: Option<OpenSpecArchiveBlockedReason>,
    pub archive_proof_digest: Option<ArtifactDigest>,
    pub idempotency_key: IdempotencyKey,
}

impl RecordOpenSpecArchiveStatusReq {
    /// Builds an OpenSpec archive cleanup status request from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when identifiers or digests are invalid, or when the
    /// evidence fields do not match the requested cleanup state.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        artifact_digest: impl Into<String>,
        openspec_change_id: impl Into<String>,
        state: OpenSpecArchiveStatusState,
        blocked_reason: Option<String>,
        archive_proof_digest: Option<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        let blocked_reason = blocked_reason
            .map(OpenSpecArchiveBlockedReason::parse)
            .transpose()?;
        let archive_proof_digest = archive_proof_digest
            .map(ArtifactDigest::parse)
            .transpose()?;
        match state {
            OpenSpecArchiveStatusState::Blocked => {
                if blocked_reason.is_none() || archive_proof_digest.is_some() {
                    return Err(CoveyTypeValidationError::new(
                        "openspec_archive_status",
                        "blocked status requires blocked_reason only",
                    ));
                }
            }
            OpenSpecArchiveStatusState::Archived => {
                if blocked_reason.is_some() || archive_proof_digest.is_none() {
                    return Err(CoveyTypeValidationError::new(
                        "openspec_archive_status",
                        "archived status requires archive_proof_digest only",
                    ));
                }
            }
        }
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            artifact_digest: ArtifactDigest::parse(artifact_digest.into())?,
            openspec_change_id: OpenSpecChangeId::parse(openspec_change_id.into())?,
            state,
            blocked_reason,
            archive_proof_digest,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to record an explicit operator blocker for one OpenSpec current-work target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordOperatorBlockerReq {
    pub session_token: SessionToken,
    pub blocker_id: OperatorBlockerId,
    pub openspec_change_id: OpenSpecChangeId,
    pub target_kind: OperatorBlockerTargetKind,
    pub subtask_id: SubtaskId,
    pub queue_id: Option<QueueId>,
    pub artifact_digest: Option<ArtifactDigest>,
    pub reason: OperatorBlockerReason,
    pub source_evidence_id: Option<OperatorBlockerEvidenceId>,
    pub idempotency_key: IdempotencyKey,
}

impl RecordOperatorBlockerReq {
    /// Builds an operator blocker request from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when identifiers are invalid or when target-specific
    /// evidence fields are missing or contradictory.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        blocker_id: impl Into<String>,
        openspec_change_id: impl Into<String>,
        target_kind: OperatorBlockerTargetKind,
        subtask_id: impl Into<String>,
        queue_id: Option<String>,
        artifact_digest: Option<String>,
        reason: impl Into<String>,
        source_evidence_id: Option<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        let queue_id = queue_id.map(QueueId::parse).transpose()?;
        let artifact_digest = artifact_digest.map(ArtifactDigest::parse).transpose()?;
        match target_kind {
            OperatorBlockerTargetKind::Subtask => {
                if queue_id.is_some() || artifact_digest.is_some() {
                    return Err(CoveyTypeValidationError::new(
                        "operator_blocker",
                        "subtask blocker must not include queue or artifact",
                    ));
                }
            }
            OperatorBlockerTargetKind::ReadyQueue => {
                if queue_id.is_none() || artifact_digest.is_none() {
                    return Err(CoveyTypeValidationError::new(
                        "operator_blocker",
                        "ready queue blocker requires queue and artifact",
                    ));
                }
            }
        }
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            blocker_id: OperatorBlockerId::parse(blocker_id.into())?,
            openspec_change_id: OpenSpecChangeId::parse(openspec_change_id.into())?,
            target_kind,
            subtask_id: SubtaskId::parse(subtask_id.into())?,
            queue_id,
            artifact_digest,
            reason: OperatorBlockerReason::parse(reason.into())?,
            source_evidence_id: source_evidence_id
                .map(OperatorBlockerEvidenceId::parse)
                .transpose()?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to resolve a durable operator blocker after an operator repair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveOperatorBlockerReq {
    pub session_token: SessionToken,
    pub blocker_id: OperatorBlockerId,
    pub resolved_reason: OperatorBlockerReason,
    pub idempotency_key: IdempotencyKey,
}

impl ResolveOperatorBlockerReq {
    /// Builds an operator blocker resolution request from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when identifiers or the resolution reason are invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        blocker_id: impl Into<String>,
        resolved_reason: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            blocker_id: OperatorBlockerId::parse(blocker_id.into())?,
            resolved_reason: OperatorBlockerReason::parse(resolved_reason.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to begin or reuse an orchestrator-owned OpenSpec archive cleanup claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeginOpenSpecArchiveCleanupReq {
    pub session_token: SessionToken,
    pub openspec_change_id: OpenSpecChangeId,
    paths: NonEmptyRepoopsPaths,
    pub idempotency_key: IdempotencyKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawBeginOpenSpecArchiveCleanupReq {
    session_token: String,
    openspec_change_id: String,
    paths: Vec<String>,
    idempotency_key: String,
}

impl BeginOpenSpecArchiveCleanupReq {
    /// Builds an archive cleanup begin request from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session, change id, paths, or idempotency key are invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        openspec_change_id: impl Into<String>,
        paths: Vec<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            openspec_change_id: OpenSpecChangeId::parse(openspec_change_id.into())?,
            paths: NonEmptyRepoopsPaths::try_from_raw(paths)?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Returns the normalized archive mutation paths.
    #[must_use]
    pub fn paths(&self) -> &[RepoopsPath] {
        self.paths.as_slice()
    }
}

impl Serialize for BeginOpenSpecArchiveCleanupReq {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        RawBeginOpenSpecArchiveCleanupReq {
            session_token: self.session_token.to_string(),
            openspec_change_id: self.openspec_change_id.to_string(),
            paths: self.paths.as_strings(),
            idempotency_key: self.idempotency_key.to_string(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BeginOpenSpecArchiveCleanupReq {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawBeginOpenSpecArchiveCleanupReq::deserialize(deserializer)?;
        Self::try_from_raw_parts(
            raw.session_token,
            raw.openspec_change_id,
            raw.paths,
            raw.idempotency_key,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// Request to finish an OpenSpec archive cleanup claim and resolve all matching blockers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishOpenSpecArchiveCleanupReq {
    pub session_token: SessionToken,
    pub openspec_change_id: OpenSpecChangeId,
    pub cleanup_claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    pub archive_proof_digest: ArtifactDigest,
    pub idempotency_key: IdempotencyKey,
}

impl FinishOpenSpecArchiveCleanupReq {
    /// Builds an archive cleanup finish request from raw scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when any identifier, fence, or digest is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        openspec_change_id: impl Into<String>,
        cleanup_claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        archive_proof_digest: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            openspec_change_id: OpenSpecChangeId::parse(openspec_change_id.into())?,
            cleanup_claim_id: ClaimId::parse(cleanup_claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            archive_proof_digest: ArtifactDigest::parse(archive_proof_digest.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to supersede a queued or in-flight queue item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersedeQueueItemReq {
    pub session_token: SessionToken,
    pub queue_id: QueueId,
    pub idempotency_key: IdempotencyKey,
}

impl SupersedeQueueItemReq {
    /// Builds a supersede request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or queue id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        queue_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            queue_id: QueueId::parse(queue_id.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to create an advisory reservation for a subtask.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawRequestReservationReq")]
pub struct RequestReservationReq {
    pub session_token: SessionToken,
    pub owner_subtask_id: SubtaskId,
    scope: ReservationScope,
    pub lease_duration_ms: LeaseDurationMs,
    pub idempotency_key: IdempotencyKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawRequestReservationReq {
    session_token: String,
    owner_subtask_id: SubtaskId,
    scope_class: ScopeClass,
    scope_key: String,
    generated_members: Vec<String>,
    lease_duration_ms: LeaseDurationMs,
    idempotency_key: String,
}

impl RequestReservationReq {
    /// Builds a reservation request from the flat CLI/API shape.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or scope class/key/member shape
    /// is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_parts(
        session_token: impl Into<String>,
        owner_subtask_id: SubtaskId,
        scope_class: ScopeClass,
        scope_key: impl Into<String>,
        generated_members: Vec<String>,
        lease_duration_ms: LeaseDurationMs,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, String> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())
                .map_err(|err| err.to_string())?,
            owner_subtask_id,
            scope: ReservationScope::from_parts(scope_class, scope_key.into(), generated_members)?,
            lease_duration_ms,
            idempotency_key: parse_idempotency_key_string(idempotency_key)?,
        })
    }

    /// Builds a reservation request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, owner id, lease duration, or
    /// scope shape is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        owner_subtask_id: impl Into<String>,
        scope_class: ScopeClass,
        scope_key: impl Into<String>,
        generated_members: Vec<String>,
        lease_duration_ms: i64,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, String> {
        Self::try_from_parts(
            session_token,
            SubtaskId::parse(owner_subtask_id.into()).map_err(|err| err.to_string())?,
            scope_class,
            scope_key,
            generated_members,
            LeaseDurationMs::parse(lease_duration_ms).map_err(|err| err.to_string())?,
            idempotency_key,
        )
    }

    /// Returns the reservation scope.
    #[must_use]
    pub const fn scope(&self) -> &ReservationScope {
        &self.scope
    }

    /// Returns the reservation scope class.
    #[must_use]
    pub const fn scope_class(&self) -> ScopeClass {
        self.scope.scope_class()
    }

    /// Returns the reservation scope key.
    #[must_use]
    pub fn scope_key(&self) -> &str {
        self.scope.scope_key()
    }

    /// Returns generated members for generated-set reservations.
    #[must_use]
    pub fn generated_members(&self) -> Vec<String> {
        self.scope.generated_members()
    }

    pub(crate) fn generated_member_strs(&self) -> impl Iterator<Item = &str> {
        self.scope.generated_member_strs()
    }
}

impl From<&RequestReservationReq> for RawRequestReservationReq {
    fn from(req: &RequestReservationReq) -> Self {
        Self {
            session_token: req.session_token.to_string(),
            owner_subtask_id: req.owner_subtask_id.clone(),
            scope_class: req.scope_class(),
            scope_key: req.scope_key().to_owned(),
            generated_members: req.generated_members(),
            lease_duration_ms: req.lease_duration_ms,
            idempotency_key: req.idempotency_key.to_string(),
        }
    }
}

impl TryFrom<RawRequestReservationReq> for RequestReservationReq {
    type Error = String;

    fn try_from(raw: RawRequestReservationReq) -> Result<Self, Self::Error> {
        Self::try_from_parts(
            raw.session_token,
            raw.owner_subtask_id,
            raw.scope_class,
            raw.scope_key,
            raw.generated_members,
            raw.lease_duration_ms,
            raw.idempotency_key,
        )
    }
}

impl Serialize for RequestReservationReq {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        RawRequestReservationReq::from(self).serialize(serializer)
    }
}

/// Request to release an existing reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseReservationReq {
    pub session_token: SessionToken,
    pub reservation_id: ReservationId,
    pub idempotency_key: IdempotencyKey,
}

impl ReleaseReservationReq {
    /// Builds a release request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or reservation id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        reservation_id: impl Into<String>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            reservation_id: ReservationId::parse(reservation_id.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Request to renew an active reservation lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewReservationReq {
    pub session_token: SessionToken,
    pub reservation_id: ReservationId,
    pub extend_by_ms: LeaseDurationMs,
    pub idempotency_key: IdempotencyKey,
}

impl RenewReservationReq {
    /// Builds a renewal request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or reservation id is invalid, or
    /// the extension is not positive.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        reservation_id: impl Into<String>,
        extend_by_ms: impl Into<i64>,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            reservation_id: ReservationId::parse(reservation_id.into())?,
            extend_by_ms: LeaseDurationMs::parse(extend_by_ms.into())?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }
}

/// Query for overlapping active reservations.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawOverlapQueryReq")]
pub struct OverlapQueryReq {
    scope: ReservationScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawOverlapQueryReq {
    scope_class: ScopeClass,
    scope_key: String,
    generated_members: Vec<String>,
}

impl OverlapQueryReq {
    /// Builds an overlap query from the flat CLI/API shape.
    ///
    /// # Errors
    ///
    /// Returns an error when the scope class/key/member shape is invalid.
    pub fn try_from_parts(
        scope_class: ScopeClass,
        scope_key: impl Into<String>,
        generated_members: Vec<String>,
    ) -> Result<Self, String> {
        Ok(Self {
            scope: ReservationScope::from_parts(scope_class, scope_key.into(), generated_members)?,
        })
    }

    /// Returns the reservation scope class.
    #[must_use]
    pub const fn scope_class(&self) -> ScopeClass {
        self.scope.scope_class()
    }

    /// Returns the reservation scope key.
    #[must_use]
    pub fn scope_key(&self) -> &str {
        self.scope.scope_key()
    }

    /// Returns generated members for generated-set overlap queries.
    #[must_use]
    pub fn generated_members(&self) -> Vec<String> {
        self.scope.generated_members()
    }

    pub(crate) fn generated_member_strs(&self) -> impl Iterator<Item = &str> {
        self.scope.generated_member_strs()
    }
}

impl From<&OverlapQueryReq> for RawOverlapQueryReq {
    fn from(req: &OverlapQueryReq) -> Self {
        Self {
            scope_class: req.scope_class(),
            scope_key: req.scope_key().to_owned(),
            generated_members: req.generated_members(),
        }
    }
}

impl TryFrom<RawOverlapQueryReq> for OverlapQueryReq {
    type Error = String;

    fn try_from(raw: RawOverlapQueryReq) -> Result<Self, Self::Error> {
        Self::try_from_parts(raw.scope_class, raw.scope_key, raw.generated_members)
    }
}

impl Serialize for OverlapQueryReq {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        RawOverlapQueryReq::from(self).serialize(serializer)
    }
}

/// Query for the Covey lifecycle facts needed by mutAI repoops preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoopsAuthoritySnapshotReq {
    pub session_token: SessionToken,
    pub claim_id: ClaimId,
    pub fence_seq: FenceSeq,
    paths: NonEmptyRepoopsPaths,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NonEmptyRepoopsPaths(Vec<RepoopsPath>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawRepoopsAuthoritySnapshotReq {
    session_token: String,
    claim_id: String,
    fence_seq: i64,
    paths: Vec<String>,
}

impl RepoopsAuthoritySnapshotReq {
    /// Builds a repoops authority snapshot request from unvalidated scalar values.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token, claim id, or fence sequence is
    /// invalid, when no path is supplied, when a path is duplicated after
    /// normalization, or when any path is empty or traverses outside the
    /// repository.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        claim_id: impl Into<String>,
        fence_seq: impl Into<i64>,
        paths: Vec<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            claim_id: ClaimId::parse(claim_id.into())?,
            fence_seq: FenceSeq::parse(fence_seq.into())?,
            paths: NonEmptyRepoopsPaths::try_from_raw(paths)?,
        })
    }

    /// Returns the non-empty, normalized mutation paths for the snapshot request.
    #[must_use]
    pub fn paths(&self) -> &[RepoopsPath] {
        self.paths.as_slice()
    }
}

impl NonEmptyRepoopsPaths {
    fn try_from_raw(paths: Vec<String>) -> Result<Self, CoveyTypeValidationError> {
        if paths.is_empty() {
            return Err(CoveyTypeValidationError::new(
                "paths",
                "must include at least one path",
            ));
        }
        let paths = paths
            .into_iter()
            .map(RepoopsPath::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Self::try_from_paths(paths)
    }

    fn try_from_paths(paths: Vec<RepoopsPath>) -> Result<Self, CoveyTypeValidationError> {
        if paths.is_empty() {
            return Err(CoveyTypeValidationError::new(
                "paths",
                "must include at least one path",
            ));
        }
        let mut seen: HashSet<&str> = HashSet::with_capacity(paths.len());
        for path in &paths {
            if !seen.insert(path.as_str()) {
                return Err(CoveyTypeValidationError::new(
                    "paths",
                    "must not contain duplicate paths",
                ));
            }
        }
        Ok(Self(paths))
    }

    fn as_slice(&self) -> &[RepoopsPath] {
        &self.0
    }

    fn as_strings(&self) -> Vec<String> {
        self.0.iter().map(ToString::to_string).collect()
    }
}

impl Serialize for RepoopsAuthoritySnapshotReq {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        RawRepoopsAuthoritySnapshotReq {
            session_token: self.session_token.to_string(),
            claim_id: self.claim_id.to_string(),
            fence_seq: self.fence_seq.get(),
            paths: self.paths.as_strings(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RepoopsAuthoritySnapshotReq {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawRepoopsAuthoritySnapshotReq::deserialize(deserializer)?;
        Self::try_from_raw_parts(raw.session_token, raw.claim_id, raw.fence_seq, raw.paths)
            .map_err(serde::de::Error::custom)
    }
}

/// Request to update the resolution state of a surfaced conflict.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawResolveConflictReq")]
pub struct ResolveConflictReq {
    session_token: SessionToken,
    conflict_id: ConflictId,
    resolution: ConflictResolutionUpdate,
    idempotency_key: IdempotencyKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConflictResolutionUpdate {
    Acknowledged,
    Resolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RawResolveConflictReq {
    session_token: SessionToken,
    conflict_id: ConflictId,
    resolution_state: ConflictResolutionState,
    idempotency_key: IdempotencyKey,
}

impl ResolveConflictReq {
    /// Builds a typed conflict resolution request from raw wire or CLI parts.
    ///
    /// # Errors
    ///
    /// Returns an error when the session token or conflict id is invalid.
    pub fn try_from_raw_parts(
        session_token: impl Into<String>,
        conflict_id: impl Into<String>,
        resolution_state: ConflictResolutionState,
        idempotency_key: impl Into<String>,
    ) -> Result<Self, CoveyTypeValidationError> {
        Ok(Self {
            session_token: SessionToken::parse(session_token.into())?,
            conflict_id: ConflictId::parse(conflict_id.into())?,
            resolution: ConflictResolutionUpdate::try_from(resolution_state)?,
            idempotency_key: parse_idempotency_key(idempotency_key)?,
        })
    }

    /// Returns the session making the resolution update.
    #[must_use]
    pub const fn session_token(&self) -> &SessionToken {
        &self.session_token
    }

    /// Returns the target conflict id.
    #[must_use]
    pub const fn conflict_id(&self) -> &ConflictId {
        &self.conflict_id
    }

    /// Returns the non-open resolution state to apply.
    #[must_use]
    pub const fn resolution_state(&self) -> ConflictResolutionState {
        self.resolution.as_state()
    }

    /// Returns the request idempotency key.
    #[must_use]
    pub const fn idempotency_key(&self) -> &IdempotencyKey {
        &self.idempotency_key
    }
}

impl ConflictResolutionUpdate {
    const fn as_state(self) -> ConflictResolutionState {
        match self {
            Self::Acknowledged => ConflictResolutionState::Acknowledged,
            Self::Resolved => ConflictResolutionState::Resolved,
        }
    }
}

impl TryFrom<ConflictResolutionState> for ConflictResolutionUpdate {
    type Error = CoveyTypeValidationError;

    fn try_from(state: ConflictResolutionState) -> Result<Self, Self::Error> {
        match state {
            ConflictResolutionState::Acknowledged => Ok(Self::Acknowledged),
            ConflictResolutionState::Resolved => Ok(Self::Resolved),
            ConflictResolutionState::Open => Err(CoveyTypeValidationError::new(
                "resolution_state",
                "resolve conflict requests must acknowledge or resolve conflicts",
            )),
        }
    }
}

impl Serialize for ResolveConflictReq {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        RawResolveConflictReq::from(self).serialize(serializer)
    }
}

impl From<&ResolveConflictReq> for RawResolveConflictReq {
    fn from(req: &ResolveConflictReq) -> Self {
        Self {
            session_token: req.session_token.clone(),
            conflict_id: req.conflict_id.clone(),
            resolution_state: req.resolution_state(),
            idempotency_key: req.idempotency_key.clone(),
        }
    }
}

impl TryFrom<RawResolveConflictReq> for ResolveConflictReq {
    type Error = CoveyTypeValidationError;

    fn try_from(raw: RawResolveConflictReq) -> Result<Self, Self::Error> {
        Ok(Self {
            session_token: raw.session_token,
            conflict_id: raw.conflict_id,
            resolution: ConflictResolutionUpdate::try_from(raw.resolution_state)?,
            idempotency_key: raw.idempotency_key,
        })
    }
}
