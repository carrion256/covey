use clap::{Args, Subcommand, ValueEnum};
use covey::{ArtifactKind, CompletionPolicy, ReviewVerdict, SubtaskKind};

use super::SessionArg;

#[derive(Subcommand, Debug)]
pub(crate) enum SubtaskCommand {
    Create(CreateSubtaskArgs),
    #[command(name = "claim-next")]
    ClaimNext(ClaimNextArgs),
    Claim(ClaimSubtaskArgs),
    Start(StartSubtaskArgs),
    Finish(FinishSubtaskArgs),
    Retry(RetrySubtaskArgs),
    Fail(FailSubtaskArgs),
    Abandon(AbandonSubtaskArgs),
    /// Move an available subtask that nobody holds to abandoned.
    Retire(RetireSubtaskArgs),
    /// Update the title or priority of an open direct work subtask.
    Update(UpdateSubtaskArgs),
    /// Reopen a settled direct work subtask back to available.
    Reopen(ReopenSubtaskArgs),
    /// Synchronize a meta task's open direct subtasks to an ordered title list.
    Sync(SyncSubtasksArgs),
    Status(SubtaskStatusArgs),
    Candidates(SubtaskCandidatesArgs),
    Availability(SubtaskAvailabilityArgs),
    Stuck(StuckSubtasksArgs),
}

#[derive(Subcommand, Debug)]
pub(crate) enum ClaimCommand {
    Renew(RenewClaimArgs),
    Release(ReleaseClaimArgs),
    Expiring(ExpiringClaimsArgs),
}

#[derive(Subcommand, Debug)]
pub(crate) enum ArtifactCommand {
    Publish(PublishArtifactArgs),
}

#[derive(Subcommand, Debug)]
pub(crate) enum ReviewCommand {
    Request(RequestReviewArgs),
    Decide(DecideReviewArgs),
    #[command(name = "permissive-land")]
    PermissiveLand(PermissiveLandReviewArgs),
}
#[derive(Args, Debug)]
pub(crate) struct CreateSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) meta_task_id: String,
    #[arg(long)]
    pub(crate) title: String,
    #[arg(long, value_enum, default_value_t = SubtaskKindArg::Work)]
    pub(crate) kind: SubtaskKindArg,
    #[arg(long, default_value_t = 100)]
    pub(crate) priority: i64,
    #[arg(long)]
    pub(crate) subtask_id: Option<String>,
    #[arg(long)]
    pub(crate) review_target_subtask_id: Option<String>,
    #[arg(long)]
    pub(crate) review_target_artifact_digest: Option<String>,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
    #[arg(long, value_enum)]
    pub(crate) completion_policy: Option<CompletionPolicyArg>,
    #[arg(long, value_enum)]
    pub(crate) evidence_policy: Option<EvidencePolicyArg>,
    #[arg(long)]
    pub(crate) routing_key: Option<String>,
    /// Subtask ids that must reach their terminal state before this subtask may
    /// be claimed. Repeat the flag to declare more than one dependency.
    #[arg(long = "depends-on", value_name = "SUBTASK_ID", action = clap::ArgAction::Append)]
    pub(crate) depends_on: Vec<String>,
}

#[derive(Args, Debug)]
pub(crate) struct ClaimNextArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long, default_value_t = 30_000)]
    pub(crate) lease_duration_ms: i64,
    #[arg(long)]
    pub(crate) meta_task_id: Option<String>,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
    #[arg(long)]
    pub(crate) routing_key: Option<String>,
    /// Start the claimed subtask in the same call.
    #[arg(long)]
    pub(crate) start: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ClaimSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) subtask_id: String,
    #[arg(long, default_value_t = 30_000)]
    pub(crate) lease_duration_ms: i64,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
    /// Start the claimed subtask in the same call.
    #[arg(long)]
    pub(crate) start: bool,
}

#[derive(Args, Debug)]
pub(crate) struct StartSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct FinishSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) evidence_digest: Option<String>,
    #[arg(long)]
    pub(crate) summary: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct RetrySubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) evidence_digest: Option<String>,
    #[arg(long)]
    pub(crate) failure_code: String,
    #[arg(long)]
    pub(crate) summary: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct FailSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) evidence_digest: Option<String>,
    #[arg(long)]
    pub(crate) failure_code: String,
    #[arg(long)]
    pub(crate) summary: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct AbandonSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct RetireSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) subtask_id: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
#[command(group(
    clap::ArgGroup::new("subtask_field_change")
        .required(true)
        .multiple(true)
        .args(["title", "priority"])
))]
pub(crate) struct UpdateSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) subtask_id: String,
    /// New title for the subtask.
    #[arg(long)]
    pub(crate) title: Option<String>,
    /// New priority for the subtask.
    #[arg(long)]
    pub(crate) priority: Option<i64>,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct ReopenSubtaskArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) subtask_id: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct SyncSubtasksArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    /// Meta-task id to synchronize.
    #[arg(long, conflicts_with_all = ["handle"], required_unless_present_any = ["handle"])]
    pub(crate) meta_task_id: Option<String>,
    /// Store-issued handle to synchronize, as `12` or `#12`.
    #[arg(
        long,
        value_name = "N",
        conflicts_with_all = ["meta_task_id"],
        required_unless_present_any = ["meta_task_id"]
    )]
    pub(crate) handle: Option<String>,
    /// Ordered subtask titles to sync to. Repeat for each item.
    #[arg(long = "title", value_name = "TITLE", required = true, action = clap::ArgAction::Append)]
    pub(crate) title: Vec<String>,
    /// Reopen a completed direct-only meta task before synchronizing.
    #[arg(long)]
    pub(crate) reopen: bool,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct SubtaskStatusArgs {
    #[arg(long)]
    pub(crate) subtask_id: String,
}

#[derive(Args, Debug)]
pub(crate) struct SubtaskCandidatesArgs {
    #[arg(long)]
    pub(crate) role: CandidateRoleArg,
    #[arg(long, default_value_t = 100)]
    pub(crate) limit: usize,
    #[arg(long)]
    pub(crate) meta_task_id: Option<String>,
    #[arg(long)]
    pub(crate) routing_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct SubtaskAvailabilityArgs {
    #[arg(long)]
    pub(crate) meta_task_id: Option<String>,
    #[arg(long)]
    pub(crate) routing_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct StuckSubtasksArgs {
    #[arg(long)]
    pub(crate) older_than_ms: i64,
    #[arg(long, default_value_t = 100)]
    pub(crate) limit: usize,
}

#[derive(Args, Debug)]
pub(crate) struct RenewClaimArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) extend_by_ms: i64,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct ReleaseClaimArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct ExpiringClaimsArgs {
    #[arg(long)]
    pub(crate) within_ms: i64,
    #[arg(long, default_value_t = 100)]
    pub(crate) limit: usize,
}

#[derive(Args, Debug)]
pub(crate) struct PublishArtifactArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) artifact_digest: String,
    #[arg(long)]
    pub(crate) artifact_kind: ArtifactKindArg,
    #[arg(long)]
    pub(crate) base_rev: String,
    #[arg(long)]
    pub(crate) manifest_path: String,
    #[arg(long)]
    pub(crate) changed_paths_digest: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct RequestReviewArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) subtask_id: String,
    #[arg(long)]
    pub(crate) artifact_digest: String,
    #[arg(long, default_value_t = 1)]
    pub(crate) priority: i64,
    #[arg(long)]
    pub(crate) review_subtask_id: Option<String>,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct DecideReviewArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) review_id: String,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) verdict: ReviewVerdictArg,
    #[arg(long)]
    pub(crate) findings_digest: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct PermissiveLandReviewArgs {
    #[command(flatten)]
    pub(crate) session: SessionArg,
    #[arg(long)]
    pub(crate) review_id: String,
    #[arg(long)]
    pub(crate) claim_id: String,
    #[arg(long)]
    pub(crate) fence_seq: i64,
    #[arg(long)]
    pub(crate) artifact_digest: String,
    #[arg(long)]
    pub(crate) findings_digest: String,
    #[arg(long)]
    pub(crate) target_ref: String,
    #[arg(long)]
    pub(crate) landed_commit_oid: Option<String>,
    #[arg(long)]
    pub(crate) receipt_digest: String,
    #[arg(long)]
    pub(crate) idempotency_key: Option<String>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub(crate) enum SubtaskKindArg {
    Work,
    Review,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub(crate) enum CandidateRoleArg {
    Executor,
    Reviewer,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub(crate) enum EvidencePolicyArg {
    Optional,
    Required,
}

impl From<EvidencePolicyArg> for covey::EvidencePolicy {
    fn from(value: EvidencePolicyArg) -> Self {
        match value {
            EvidencePolicyArg::Optional => covey::EvidencePolicy::Optional,
            EvidencePolicyArg::Required => covey::EvidencePolicy::Required,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "snake_case")]
pub(crate) enum CompletionPolicyArg {
    Direct,
    Reviewed,
    CanonicalApply,
}

impl From<CompletionPolicyArg> for CompletionPolicy {
    fn from(value: CompletionPolicyArg) -> Self {
        match value {
            CompletionPolicyArg::Direct => CompletionPolicy::Direct,
            CompletionPolicyArg::Reviewed => CompletionPolicy::Reviewed,
            CompletionPolicyArg::CanonicalApply => CompletionPolicy::CanonicalApply,
        }
    }
}

impl From<CandidateRoleArg> for covey::SessionRole {
    fn from(value: CandidateRoleArg) -> Self {
        match value {
            CandidateRoleArg::Executor => covey::SessionRole::Executor,
            CandidateRoleArg::Reviewer => covey::SessionRole::Reviewer,
        }
    }
}

impl From<SubtaskKindArg> for SubtaskKind {
    fn from(value: SubtaskKindArg) -> Self {
        match value {
            SubtaskKindArg::Work => SubtaskKind::Work,
            SubtaskKindArg::Review => SubtaskKind::Review,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub(crate) enum ArtifactKindArg {
    PatchBundle,
    IsolatedCommitRef,
    TreeBundle,
    FindingsBundle,
    VerificationBundle,
}

impl From<ArtifactKindArg> for ArtifactKind {
    fn from(value: ArtifactKindArg) -> Self {
        match value {
            ArtifactKindArg::PatchBundle => ArtifactKind::PatchBundle,
            ArtifactKindArg::IsolatedCommitRef => ArtifactKind::IsolatedCommitRef,
            ArtifactKindArg::TreeBundle => ArtifactKind::TreeBundle,
            ArtifactKindArg::FindingsBundle => ArtifactKind::FindingsBundle,
            ArtifactKindArg::VerificationBundle => ArtifactKind::VerificationBundle,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub(crate) enum ReviewVerdictArg {
    Approve,
    ChangesRequested,
    Blocked,
}

impl From<ReviewVerdictArg> for ReviewVerdict {
    fn from(value: ReviewVerdictArg) -> Self {
        match value {
            ReviewVerdictArg::Approve => ReviewVerdict::Approve,
            ReviewVerdictArg::ChangesRequested => ReviewVerdict::ChangesRequested,
            ReviewVerdictArg::Blocked => ReviewVerdict::Blocked,
        }
    }
}
