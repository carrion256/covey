use super::*;

pub(crate) fn render_success(render_mode: OutputMode, rendered: &Rendered) {
    match render_mode {
        OutputMode::Json => {
            write_json_stdout(&SuccessEnvelope {
                ok: true,
                data: rendered.data.clone(),
                warnings: Vec::new(),
            });
        }
        OutputMode::Human => {
            print_line(&rendered.human, &mut io::stdout());
        }
    }
}

pub(crate) fn render_error(render_mode: OutputMode, report: &ReportableError) {
    match render_mode {
        OutputMode::Json => {
            write_json_stderr(&ErrorEnvelope {
                ok: false,
                code: report.code,
                reason: report.reason,
                message: report.message.clone(),
                suggestions: report.suggestions.clone(),
            });
        }
        OutputMode::Human => {
            let mut stderr = io::stderr();
            let _ = writeln!(stderr, "{}: {}", report.code, report.message);
            for suggestion in &report.suggestions {
                let _ = writeln!(stderr, "hint: {}", suggestion);
            }
        }
    }
}

pub(crate) fn resolve_output_mode(raw_args: &[OsString]) -> OutputMode {
    let root = parser_root();
    let mut requested = false;
    scan_command_line(&root, raw_args, |flag| requested |= flag == "--json");
    if requested || !io::stdout().is_terminal() {
        OutputMode::Json
    } else {
        OutputMode::Human
    }
}

/// Whether the command line asks for the version line. `--version` and `-V`
/// count only in flag position, so a flag value that spells one is not a
/// request.
pub(crate) fn version_requested(raw_args: &[OsString]) -> bool {
    let root = parser_root();
    let mut requested = false;
    scan_command_line(&root, raw_args, |flag| {
        requested |= flag == "--version" || flag == "-V";
    });
    requested
}

/// The declared parser, built so its arguments are final.
fn parser_root() -> clap::Command {
    let mut root = <Cli as clap::CommandFactory>::command();
    root.build();
    root
}

/// Walks the command line the way the parser reads it. `on_flag` sees every flag
/// token in flag position, spelled without an inline value, and the return is
/// the deepest subcommand the line names.
///
/// The token after a flag that takes a value is that flag's value when it does
/// not look like an option, which is how clap reads one without
/// `allow_hyphen_values`; `--` ends flag parsing; and the first token that is
/// neither a flag nor a subcommand is a positional, which ends the walk.
///
/// ponytail: the parser declares no short flag, so a short flag that took a
/// value would need the same skip.
fn scan_command_line<'a>(
    root: &'a clap::Command,
    raw_args: &[OsString],
    mut on_flag: impl FnMut(&str),
) -> &'a clap::Command {
    let mut command = root;
    let mut tokens = raw_args.iter().skip(1).peekable();
    while let Some(token) = tokens.next() {
        let Some(token) = token.to_str() else {
            continue;
        };
        if token == "--" {
            break;
        }
        let Some(long) = token.strip_prefix("--") else {
            if token.len() > 1 && token.starts_with('-') {
                on_flag(token);
                continue;
            }
            let Some(subcommand) = command.find_subcommand(token) else {
                break;
            };
            command = subcommand;
            continue;
        };
        let (flag, inline_value) = match long.split_once('=') {
            Some((flag, _)) => (flag, true),
            None => (long, false),
        };
        on_flag(&token[..2 + flag.len()]);
        if !inline_value
            && takes_value_anywhere(root, flag)
            && !is_flag_token(tokens.peek().copied())
        {
            tokens.next();
        }
    }
    command
}

/// Whether any command of the parser declares this long flag with a value.
fn takes_value_anywhere(command: &clap::Command, long: &str) -> bool {
    command
        .get_arguments()
        .any(|arg| arg.get_long() == Some(long) && arg.get_action().takes_values())
        || command
            .get_subcommands()
            .any(|subcommand| takes_value_anywhere(subcommand, long))
}

/// Whether clap would read a token as an option rather than as a value. No
/// argument sets `allow_hyphen_values`, so an option's value must not begin
/// with `-`; a bare `-` names no option and stays a value.
fn is_flag_token(token: Option<&OsString>) -> bool {
    match token.and_then(|token| token.to_str()) {
        Some(token) => token.len() > 1 && token.starts_with('-'),
        None => false,
    }
}

pub(crate) fn exit_code_for_clap_kind(kind: clap::error::ErrorKind) -> u8 {
    match kind {
        clap::error::ErrorKind::DisplayHelp => 0,
        _ => 2,
    }
}

fn write_json_stdout<T: Serialize>(value: &T) {
    let mut stdout = io::stdout();
    let _ = serde_json::to_writer(&mut stdout, value);
    let _ = stdout.write_all(b"\n");
}

fn write_json_stderr<T: Serialize>(value: &T) {
    let mut stderr = io::stderr();
    let _ = serde_json::to_writer(&mut stderr, value);
    let _ = stderr.write_all(b"\n");
}

pub(crate) fn print_line(message: &str, writer: &mut impl Write) {
    let _ = writeln!(writer, "{message}");
}

pub(crate) fn short_help_payload() -> Value {
    serde_json::to_value(ShortHelpPayload::new()).expect("short help payload")
}

pub(crate) fn help_payload(help_text: &str, raw_args: &[OsString]) -> Value {
    serde_json::to_value(HelpPayload::new(help_text.to_owned(), raw_args)).expect("help payload")
}

pub(crate) fn version_payload() -> Value {
    serde_json::to_value(VersionPayload::new()).expect("version payload")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputMode {
    Human,
    Json,
}

#[derive(Debug)]
pub(crate) struct OutputError {
    pub(crate) mode: OutputMode,
    pub(crate) report: ReportableError,
}

impl OutputError {
    pub(crate) fn new(mode: OutputMode, report: ReportableError) -> Self {
        Self { mode, report }
    }

    pub(crate) fn from_covey(mode: OutputMode, error: CoveyError) -> Self {
        Self {
            mode,
            report: ReportableError::from(error),
        }
    }
}

#[derive(Debug)]
pub(crate) struct ReportableError {
    pub(crate) exit_code: u8,
    pub(crate) code: &'static str,
    /// Snake-case name of the specific refusal: the `CoveyError` variant, or
    /// `invalid_args` for a usage error raised by the CLI itself.
    pub(crate) reason: &'static str,
    pub(crate) message: String,
    pub(crate) suggestions: Vec<String>,
}

impl ReportableError {
    pub(crate) fn invalid_args(message: impl Into<String>, suggestions: Vec<String>) -> Self {
        Self {
            exit_code: 2,
            code: "invalid_args",
            reason: "invalid_args",
            message: message.into(),
            suggestions,
        }
    }
}

impl From<CoveyError> for ReportableError {
    fn from(error: CoveyError) -> Self {
        use CoveyError::{
            AmbiguousCurrentWorkBlocker, ApplyGateEvidenceMissing,
            ApplyGateSeparationOfDutiesViolation, ArtifactDigestCollision, ArtifactNotFound,
            AttemptEvidenceRequired, ClaimNotFound, ClaimNotHeld, CompletionPolicyViolation,
            ConflictNotFound, CurrentWorkBlockerNotFound, DatabaseError, DuplicateSubtaskId,
            FenceTokenMismatch, IdempotencyConflict, IllegalTransition, ImportDuplicate,
            ImportSourceNotFound, InputTooLarge, InvalidEventShape, InvalidIdempotencyKey,
            InvalidImportDestination, InvalidImportRow, InvalidLeaseDuration,
            InvalidObservabilityRow, InvalidPath, InvalidReadyQueueMetrics,
            InvalidRuntimeAttestation, InvalidSessionToken, InvalidSourceSchema,
            InvalidSubtaskDependency, LeaseExpired, MetaTaskNotFound, MetaTaskUnavailable,
            MigrationError, NotClaimOwner, NotQueueClaimOwner, QueueItemNotFound,
            ReservationNotFound, ReviewAlreadyOpen, ReviewKindMismatch, ReviewNotFound,
            RuntimeAttestationMissing, SeparationOfDutiesViolation, SerializationError,
            SessionAlreadyActive, SessionAlreadyHasActiveSubtask, SessionNotActive,
            SessionNotFound, SourceLinkExists, StaleFenceToken, StaleReviewArtifact,
            SubtaskAlreadyClaimed, SubtaskDependencyNotFound, SubtaskDependencyUnsatisfiable,
            SubtaskNotFound, TypeValidationError, UnknownArtifactDigest, WrongRole,
        };

        use CoveyError::{
            MetaTaskAlreadySuperseded, MetaTaskHandleNotFound, MetaTaskHasOpenSubtasks,
            NoActiveSession, StoreBusy, StoreMigrationRequired, StoreNotFound, StoreReadOnly,
        };

        let reason: &'static str = (&error).into();
        match error {
            SessionNotFound
            | SubtaskNotFound
            | ArtifactNotFound
            | ReviewNotFound
            | MetaTaskNotFound
            | ReservationNotFound
            | ClaimNotFound
            | QueueItemNotFound
            | ConflictNotFound
            | CurrentWorkBlockerNotFound { .. }
            | UnknownArtifactDigest { .. }
            | SubtaskDependencyNotFound { .. }
            | ImportSourceNotFound { .. }
            | MetaTaskHandleNotFound { .. } => Self {
                exit_code: 1,
                code: "not_found",
                reason,
                message: error.to_string(),
                suggestions: vec!["Check the referenced id or digest.".into()],
            },
            NoActiveSession { .. } => Self {
                exit_code: 1,
                code: "not_found",
                reason,
                message: error.to_string(),
                suggestions: vec![
                    "No session was registered: a command that continues held work, a \
                     `session` command, and any command under --read-only only look the \
                     session up. Start work first, or name the role with --as-role."
                        .into(),
                ],
            },
            InvalidLeaseDuration { .. }
            | InvalidPath { .. }
            | InputTooLarge { .. }
            | InvalidRuntimeAttestation { .. }
            | InvalidIdempotencyKey { .. }
            | InvalidSourceSchema { .. }
            | InvalidImportDestination { .. }
            | InvalidImportRow { .. }
            | InvalidEventShape { .. }
            | InvalidObservabilityRow { .. }
            | InvalidReadyQueueMetrics { .. }
            | InvalidSubtaskDependency { .. }
            | AttemptEvidenceRequired { .. }
            | TypeValidationError(_) => Self {
                exit_code: 2,
                code: "invalid_args",
                reason,
                message: error.to_string(),
                suggestions: vec!["Fix the request shape and retry.".into()],
            },
            WrongRole { .. }
            | NotClaimOwner { .. }
            | NotQueueClaimOwner { .. }
            | SeparationOfDutiesViolation { .. }
            | ApplyGateSeparationOfDutiesViolation { .. } => Self {
                exit_code: 3,
                code: "permission_denied",
                reason,
                message: error.to_string(),
                suggestions: vec!["Use a session with the required role or ownership.".into()],
            },
            SessionAlreadyActive { .. }
            | SessionNotActive { .. }
            | SessionAlreadyHasActiveSubtask { .. }
            | InvalidSessionToken { .. }
            | IllegalTransition { .. }
            | SubtaskAlreadyClaimed { .. }
            | StaleFenceToken { .. }
            | FenceTokenMismatch
            | ClaimNotHeld { .. }
            | LeaseExpired { .. }
            | ReviewKindMismatch
            | ReviewAlreadyOpen { .. }
            | StaleReviewArtifact { .. }
            | MetaTaskUnavailable { .. }
            | ArtifactDigestCollision { .. }
            | DuplicateSubtaskId { .. }
            | SubtaskDependencyUnsatisfiable { .. }
            | CompletionPolicyViolation { .. }
            | IdempotencyConflict { .. }
            | ImportDuplicate { .. }
            | ApplyGateEvidenceMissing { .. }
            | AmbiguousCurrentWorkBlocker { .. }
            | RuntimeAttestationMissing { .. }
            | MetaTaskHasOpenSubtasks { .. }
            | MetaTaskAlreadySuperseded { .. } => Self {
                exit_code: 4,
                code: "conflict",
                reason,
                message: error.to_string(),
                suggestions: vec![
                    "Refresh state and retry with current ids, leases, and fence tokens.".into(),
                ],
            },
            StoreNotFound { .. } => Self {
                exit_code: 1,
                code: "store_not_found",
                reason,
                message: error.to_string(),
                suggestions: vec![
                    "Name the store with --db or COVEY_DB_PATH; a missing store is created \
                     only at a path named that way, and only by a write command."
                        .into(),
                ],
            },
            StoreReadOnly => Self {
                exit_code: 3,
                code: "store_read_only",
                reason,
                message: error.to_string(),
                suggestions: vec!["Re-run the command without --read-only to allow writes.".into()],
            },
            StoreMigrationRequired { .. } => Self {
                exit_code: 4,
                code: "store_migration_required",
                reason,
                message: error.to_string(),
                suggestions: vec![
                    "Run a write command with this binary to migrate the store.".into(),
                ],
            },
            StoreBusy => Self {
                exit_code: 6,
                code: "busy",
                reason,
                message: error.to_string(),
                suggestions: vec!["Retry the same command with the same idempotency key.".into()],
            },
            SourceLinkExists { .. } => Self {
                exit_code: 4,
                code: "source_link_exists",
                reason,
                message: error.to_string(),
                suggestions: vec![
                    "A meta task keeps exactly one source link; read it with `covey meta status`."
                        .into(),
                ],
            },
            DatabaseError(_) | MigrationError(_) | SerializationError(_) => Self {
                exit_code: 5,
                code: "internal_error",
                reason,
                message: error.to_string(),
                suggestions: vec!["Inspect the database path and runtime logs.".into()],
            },
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Rendered {
    pub(crate) data: Value,
    pub(crate) human: String,
}

impl Rendered {
    pub(crate) fn summary<T: Serialize>(value: T, human: String) -> Self {
        Self {
            data: serde_json::to_value(value).expect("serializable result"),
            human,
        }
    }

    pub(crate) fn pretty<T: Serialize>(value: T) -> Self {
        let data = serde_json::to_value(value).expect("serializable result");
        let human = serde_json::to_string_pretty(&data).expect("pretty json");
        Self { data, human }
    }
}

#[derive(Serialize)]
pub(crate) struct SuccessEnvelope {
    pub(crate) ok: bool,
    pub(crate) data: Value,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) warnings: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct ErrorEnvelope {
    pub(crate) ok: bool,
    pub(crate) code: &'static str,
    pub(crate) reason: &'static str,
    pub(crate) message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) suggestions: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct ShortHelpPayload {
    pub(crate) command: &'static str,
    pub(crate) version: &'static str,
    pub(crate) usage: &'static str,
    pub(crate) groups: &'static [&'static str],
    pub(crate) global_flags: &'static [&'static str],
    pub(crate) examples: &'static [&'static str],
}

impl ShortHelpPayload {
    fn new() -> Self {
        Self {
            command: "covey",
            version: env!("CARGO_PKG_VERSION"),
            usage: "covey <group> <command> [flags]",
            groups: COMMAND_GROUPS,
            global_flags: &["--db PATH", "--json"],
            examples: EXAMPLES,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct HelpPayload {
    pub(crate) command: &'static str,
    pub(crate) version: &'static str,
    pub(crate) help_text: String,
    pub(crate) summary: ShortHelpPayload,
    /// The command the help was asked for: its own flags and every command
    /// below it.
    pub(crate) target: CommandHelp,
    /// The flags every command accepts.
    pub(crate) global_flags: Vec<FlagHelp>,
}

impl HelpPayload {
    fn new(help_text: String, raw_args: &[OsString]) -> Self {
        let mut root = <Cli as clap::CommandFactory>::command();
        root.build();
        Self {
            command: "covey",
            version: env!("CARGO_PKG_VERSION"),
            help_text,
            summary: ShortHelpPayload::new(),
            target: CommandHelp::of(help_target(&root, raw_args)),
            global_flags: root
                .get_arguments()
                .filter(|arg| arg.is_global_set())
                .filter_map(FlagHelp::of)
                .collect(),
        }
    }
}

/// The command a help request names: the deepest subcommand on the command
/// line. The value of a flag is skipped, so it is never read as a subcommand.
fn help_target<'a>(root: &'a clap::Command, raw_args: &[OsString]) -> &'a clap::Command {
    scan_command_line(root, raw_args, |_| {})
}

/// One command as the parser declares it: its own flags and its subcommands.
#[derive(Serialize)]
pub(crate) struct CommandHelp {
    pub(crate) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) about: Option<String>,
    pub(crate) flags: Vec<FlagHelp>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) commands: Vec<CommandHelp>,
}

impl CommandHelp {
    fn of(command: &clap::Command) -> Self {
        Self {
            name: command.get_name().to_owned(),
            about: command.get_about().map(ToString::to_string),
            flags: command
                .get_arguments()
                .filter(|arg| !arg.is_global_set())
                .filter_map(FlagHelp::of)
                .collect(),
            commands: command
                .get_subcommands()
                .filter(|subcommand| subcommand.get_name() != "help")
                .map(Self::of)
                .collect(),
        }
    }
}

/// One flag as the parser declares it. A flag without `value_name` is a
/// switch.
#[derive(Serialize)]
pub(crate) struct FlagHelp {
    pub(crate) long: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) value_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) help: Option<String>,
    pub(crate) required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) env: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) possible_values: Vec<String>,
}

impl FlagHelp {
    /// Describes a named, visible flag. The built-in help and version flags
    /// and positional arguments have no entry.
    fn of(arg: &clap::Arg) -> Option<Self> {
        let long = arg.get_long()?;
        if arg.is_hide_set() || matches!(long, "help" | "version") {
            return None;
        }
        Some(Self {
            long: format!("--{long}"),
            value_name: arg.get_action().takes_values().then(|| {
                arg.get_value_names()
                    .and_then(|names| names.first())
                    .map_or_else(|| arg.get_id().as_str().to_uppercase(), ToString::to_string)
            }),
            help: arg.get_help().map(ToString::to_string),
            required: arg.is_required_set(),
            env: arg
                .get_env()
                .map(|name| name.to_string_lossy().into_owned()),
            possible_values: arg
                .get_possible_values()
                .iter()
                .filter(|value| !value.is_hide_set())
                .map(|value| value.get_name().to_owned())
                .collect(),
        })
    }
}

#[derive(Serialize)]
pub(crate) struct VersionPayload {
    pub(crate) command: &'static str,
    pub(crate) version: &'static str,
    pub(crate) commit: &'static str,
    pub(crate) dirty: bool,
}

impl VersionPayload {
    fn new() -> Self {
        Self {
            command: "covey",
            version: env!("CARGO_PKG_VERSION"),
            commit: build_commit(),
            dirty: build_dirty(),
        }
    }
}

/// Render payload for a computed digest.
#[derive(Serialize)]
pub(crate) struct DigestPayload {
    pub(crate) algorithm: &'static str,
    pub(crate) digest: String,
}

impl DigestPayload {
    /// A blake3 digest, spelled the way every digest the store records is.
    pub(crate) fn blake3(digest: String) -> Self {
        Self {
            algorithm: "blake3",
            digest,
        }
    }
}

/// Commit hash recorded for this build, or `unknown` outside a git checkout.
pub(crate) fn build_commit() -> &'static str {
    env!("COVEY_BUILD_COMMIT")
}

/// Whether tracked files differed from HEAD when this binary was compiled.
pub(crate) fn build_dirty() -> bool {
    env!("COVEY_BUILD_DIRTY") == "true"
}

/// The human-readable line printed by `--version`.
pub(crate) fn version_line() -> String {
    format!("covey {} ({})", env!("CARGO_PKG_VERSION"), build_commit())
}

#[derive(Serialize)]
pub(crate) struct SessionTokenAck {
    pub(crate) operation: &'static str,
    pub(crate) session_token: String,
}

#[derive(Serialize)]
pub(crate) struct MetaTaskRef {
    pub(crate) meta_task_id: String,
    #[serde(skip_serializing_if = "is_false")]
    pub(crate) deduplicated: bool,
    /// State of the returned task: the fresh one, or the open task a dedupe
    /// key resolved to.
    pub(crate) state: covey::MetaTaskState,
    /// The work subtasks filed with the task; empty when none were asked for
    /// and when a dedupe key resolved to an existing task.
    pub(crate) subtasks: Vec<covey::SubmittedSubtask>,
}

#[derive(Serialize)]
pub(crate) struct MetaTaskAck {
    pub(crate) operation: &'static str,
    pub(crate) meta_task_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) closure: Option<covey::MetaTaskClosure>,
}

#[derive(Serialize)]
pub(crate) struct MetaTaskAnnotationAck {
    pub(crate) operation: &'static str,
    pub(crate) meta_task_id: String,
    pub(crate) key: String,
    pub(crate) value: Option<String>,
}

/// Keeps an ordinary submission ack byte-identical to one without dedupe
/// reporting.
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Serialize)]
pub(crate) struct SubtaskRef {
    pub(crate) subtask_id: String,
}

#[derive(Serialize)]
pub(crate) struct ClaimFenceAck {
    pub(crate) operation: &'static str,
    pub(crate) claim_id: String,
    pub(crate) fence_seq: i64,
}

#[derive(Serialize)]
pub(crate) struct ArtifactPublishAck {
    pub(crate) operation: &'static str,
    pub(crate) artifact_digest: String,
    pub(crate) artifact_kind: String,
    pub(crate) claim_id: String,
    pub(crate) fence_seq: i64,
}

#[derive(Serialize)]
pub(crate) struct ReviewRef {
    pub(crate) review_id: String,
}

#[derive(Serialize)]
pub(crate) struct ReviewDecisionAck {
    pub(crate) operation: &'static str,
    pub(crate) review_id: String,
    pub(crate) claim_id: String,
    pub(crate) fence_seq: i64,
    pub(crate) verdict: ReviewDecisionAckVerdict,
    pub(crate) followup_subtask_id: Option<String>,
    pub(crate) receipt_digest: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ReviewDecisionAckVerdict {
    Approve,
    ChangesRequested,
    Blocked,
}

#[derive(Serialize)]
pub(crate) struct QueueRef {
    pub(crate) queue_id: String,
}

#[derive(Serialize)]
pub(crate) struct QueueClaimAck {
    pub(crate) operation: &'static str,
    pub(crate) queue_id: String,
    pub(crate) claim_fence_seq: i64,
}

#[derive(Serialize)]
pub(crate) struct QueueOpAck {
    pub(crate) operation: &'static str,
    pub(crate) queue_id: String,
}
/// Render payload for a recorded landing receipt: the queue item that landed,
/// and the artifact and commit the record names.
#[derive(Serialize)]
pub(crate) struct LandingReceiptAck {
    pub(crate) operation: &'static str,
    pub(crate) queue_id: String,
    pub(crate) artifact_digest: String,
    pub(crate) landed_commit_oid: String,
}

#[derive(Serialize)]
pub(crate) struct ReservationRef {
    pub(crate) reservation_id: String,
}

#[derive(Serialize)]
pub(crate) struct ReservationAck {
    pub(crate) operation: &'static str,
    pub(crate) reservation_id: String,
}

#[derive(Serialize)]
pub(crate) struct ConflictResolutionAck {
    pub(crate) operation: &'static str,
    pub(crate) conflict_id: String,
    pub(crate) resolution_state: String,
}

/// Render payload for a successful V1 bd batch import.
///
/// Mirrors `covey::ImportBdV1Result` with an added `operation` field so the
/// JSON envelope stays consistent with other Covey mutation acks.
#[derive(Serialize)]
pub(crate) struct ImportBdV1Ack {
    pub(crate) operation: &'static str,
    pub(crate) meta_task_id: String,
    pub(crate) imported_count: usize,
    pub(crate) skipped_count: usize,
    pub(crate) items: Vec<covey::ImportBdV1ItemResult>,
}

/// Render payload for a successful OpenSpec import or dry-run plan.
#[derive(Serialize)]
pub(crate) struct ImportOpenSpecAck {
    pub(crate) operation: &'static str,
    pub(crate) change_id: String,
    pub(crate) meta_task_id: String,
    pub(crate) status: &'static str,
    pub(crate) readiness: CoveyImportReadinessAck,
    pub(crate) product_impact: CoveyImportProductImpactAck,
    pub(crate) dry_run: bool,
    pub(crate) created: usize,
    pub(crate) updated: usize,
    pub(crate) unchanged: usize,
    pub(crate) conflicts: Vec<covey::ImportOpenSpecConflict>,
    pub(crate) items: Vec<covey::ImportOpenSpecItemResult>,
}

/// Product-impact projection for an OpenSpec import operation.
#[derive(Serialize)]
pub(crate) struct CoveyImportProductImpactAck {
    pub(crate) product_files_changed: bool,
    pub(crate) product_tests_run: bool,
    pub(crate) covey_imported: bool,
    pub(crate) apply_receipt: bool,
    pub(crate) shipped_evidence: bool,
}

impl CoveyImportProductImpactAck {
    pub(crate) const fn for_openspec_import(dry_run: bool) -> Self {
        Self {
            product_files_changed: false,
            product_tests_run: false,
            covey_imported: !dry_run,
            apply_receipt: false,
            shipped_evidence: false,
        }
    }
}

/// Domain-specific readiness projection for an OpenSpec import operation.
#[derive(Serialize)]
pub(crate) struct CoveyImportReadinessAck {
    pub(crate) planning_ready: bool,
    pub(crate) covey_import_ready: bool,
    pub(crate) covey_imported: bool,
    pub(crate) implementation_ready: bool,
    pub(crate) execution_ready: bool,
    pub(crate) review_approved: bool,
    pub(crate) apply_queued: bool,
    pub(crate) apply_authorized: bool,
    pub(crate) landed: bool,
    pub(crate) shipped_verified: bool,
    pub(crate) not_imported: bool,
}

impl CoveyImportReadinessAck {
    pub(crate) const fn for_openspec_import(dry_run: bool) -> Self {
        Self {
            planning_ready: true,
            covey_import_ready: true,
            covey_imported: !dry_run,
            implementation_ready: false,
            execution_ready: !dry_run,
            review_approved: false,
            apply_queued: false,
            apply_authorized: false,
            landed: false,
            shipped_verified: false,
            not_imported: dry_run,
        }
    }
}
