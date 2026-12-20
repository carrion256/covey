# Covey

Covey is a small, correctness-critical coordination substrate for agent cohorts. It stores the shared state for a decomposed task and answers four questions:

1. What work exists?
2. Who is doing what right now?
3. What result or artifact did a session produce?
4. What happened, in order?

That is the whole job. Covey stores state, enforces invariants, and exposes
changes. It can serve as a local agent work queue, but it does not plan work,
supervise or spawn agents, apply patches, invoke models, or act as a
general-purpose workflow engine.

Covey is the transactional coordination substrate that higher-level agent-cohort
stacks embed: schedulers, apply gates, and settlement/landing authorities all
talk to Covey for the state that must never be ambiguous. It is intentionally
not an orchestrator — it is the floor underneath one.

Version: `0.1.0`.

## Scope

Covey is intentionally narrow.

- It is not an orchestrator.
- It is not a merge queue.
- It is not a message bus.
- It is not a general application database.
- It is not a distributed system.
- It is not a replacement for git, mutAI, or other higher-level coordination systems.
- It is not an agent supervisor, polling loop, process scheduler, or retry timer.

If a proposed feature does more than store, constrain, and notify, it probably belongs somewhere else.

## Design Principles

- Stability over features. Covey is the floor other components depend on.
- Integrity by construction. Invariants live in database constraints or transaction-scoped checks, not comments.
- Transactional atomicity. Every state change and its event-log append happen in one transaction or not at all.
- State-first design. Relational tables are authoritative; the event log is a consequence of mutations, not the source of truth.
- Loud failure. Invalid operations return typed errors at the API boundary.

## Architecture

The intended v1 shape is a single Rust coordination service over one authoritative transactional store. The first deployment mode is embedded: wrapper processes link the `covey` crate directly and share one Covey state store.

In this repository, the embedded library API is the primary interface. Daemonizing it behind HTTP or gRPC later should be a transport concern, not a data-model change.

Embedded-first keeps early development simple. Moving to a daemon later should be a transport change, not a data-model rewrite.

## Core Model

Covey tracks a fixed set of entities:

- `sessions`: who is connected, what role they have, and when they last heartbeated
- `meta_tasks`: top-level operator work items
- `meta_task_source_links`, `meta_task_supersedes`, `meta_task_dedupe_keys`,
  `meta_task_annotations`: side rows holding a source backlink, supersede
  links, the principal-scoped dedupe keys tasks were filed under, and
  annotations with a closed key set
- `subtasks`: decomposed units of work with immutable completion and evidence
  policies and exact routing keys, including first-class review subtasks
- `claims`: fenced ownership of a subtask, with a lease and the lease duration
  its owner asked for
- `subtask_attempt_outcomes`: immutable success, retryable-failure, or
  terminal-failure receipts for direct work attempts
- `artifacts`: immutable outputs identified by digest
- `reviews`: verdicts attached to an exact artifact digest
- `reservations`: advisory path-scope hints for planning
- `ready_queue`: approved artifacts waiting for apply, with leased apply claims
- `event_log`: change feed for subscribers. Rows are only ever appended;
  `maint prune --events` is the one command that removes rows, and only by age
- `conflicts`: visible unresolved situations needing intervention

Schema changes are forward-only.

## Invariants That Matter

Covey exists to make invalid states hard or impossible.

- At most one active session per `agent_principal_id` and role; one principal
  may hold sessions in several roles at the same time
- At most one held claim per subtask
- Fence tokens increase monotonically per subtask claim lifecycle
- Completion policy, evidence policy, and routing key are immutable task facts
- Candidate reads and `claim-next` match one exact routing key; without
  configuration, that route is `default`
- Direct attempt outcomes require the current held claim and exact fence, and
  close that claim in the same transaction
- A held claim stays valid for its owner after its lease lapses. The lease
  decides only when the claim may be taken away. Once `maint expire-claims` or
  the next claim on that subtask has expired it, the old owner's calls answer
  `claim_not_held`; stale-session reaping expires it together with its
  session, and the old owner's calls then answer `session_not_active`
- `direct` work cannot publish artifacts, request review, or enter the apply
  queue; `reviewed` work cannot enter the apply queue; only
  `canonical_apply` work can reach `applied`
- Ready-queue apply claims are fenced and leased before apply completion is accepted
- Artifact digests are unique and immutable
- Reviews bind to one exact artifact digest; a new artifact requires a new review
- At most one queued or in-flight ready-queue entry per subtask
- Every successful state change appends its event-log row in the same
  transaction. A mutation that causes a further change appends a row for that
  too: a meta task that its last settled subtask completes
  (`meta_task_auto_completed`), a task that a superseding submission retires
- Failed validations append no event-log row and leave no partial state
- Every meta task carries a unique numeric handle issued by the store and
  numbered by the schema in creation order
- A meta task ends in `completed` or `cancelled` with a typed closure reason:
  `done`, `upstream_closed`, `superseded`, or `dropped`; rows that predate
  migration 038 carry none
- A replaced meta task has at most one replacement
- A submission with a dedupe key resolves to the submitting principal's open
  meta task under that key when one exists; a task that ended keeps its key and
  never matches
- A store opened with `--read-only` refuses every write
- Timestamps written by mutations never run backwards: store time is the wall
  clock ratcheted through the lease clock inside each write transaction. A
  wall clock that read ahead and was set right leaves store time at the
  highest reading until real time passes it

These guarantees are enforced through database constraints plus transactional checks in the Covey API layer.

## Completion Policies

Every work subtask has one immutable completion policy:

- `direct` (default): the executor records a fenced attempt receipt with a
  summary and optional evidence digest. Success ends in `completed`; a retryable
  failure returns the task to `available`; a terminal failure ends in `failed`.
- `reviewed`: the executor publishes a non-applyable immutable artifact and an
  independent reviewer decides the exact digest. Approval ends in `completed`
  without creating an apply-queue item. Generated review subtasks inherit the
  source task's completion policy and routing key.
- `canonical_apply`: the executor publishes an applyable artifact, review
  approval creates the apply-queue item, and authorized landing ends in
  `applied`.

Existing canonical findings and verification artifacts retain the prior
review-to-`applied` compatibility path without an apply-queue item. That path
does not grant direct completion and does not represent Authority settlement.

```mermaid
stateDiagram-v2
    [*] --> available
    available --> claimed
    claimed --> in_progress
    in_progress --> completed: direct success
    in_progress --> available: direct retryable failure
    in_progress --> failed: direct terminal failure
    in_progress --> artifact_published: reviewed / canonical_apply
    artifact_published --> review_pending
    review_pending --> completed: reviewed approval
    review_pending --> approved: canonical_apply approval
    approved --> ready_for_apply
    ready_for_apply --> applied
```

Canonical-apply approval is a transaction boundary: when a review verdict
approves that policy's current artifact, Covey advances the work to
`ready_for_apply` and creates the queued apply item in the same lifecycle
mutation. The explicit queue enqueue API remains idempotent for callers that
retry after approval, and `queue reconcile-apply` materializes old
approved/ready-for-apply rows that pre-date this invariant. Reviewed approval
instead ends at `completed` without queue state.

Failed review verdicts move the reviewed work subtask to immutable evidence
states: `changes_requested` or `blocked`. Covey creates a new `available` work
subtask linked to the review findings for follow-up execution instead of
reclaiming the failed subtask. Terminal work states include `completed`,
`failed`, `applied`, and `abandoned`; only the state appropriate to the task's
completion policy counts as successful dependency evidence.

Claims are simpler:

`held -> released | expired | revoked`

Reviews are keyed to artifact digests, so stale approvals cannot accidentally bless new outputs.

An attempt receipt is Covey coordination evidence. It proves which live
claim/fence recorded an outcome; it is not Authority evidence, review approval,
repo mutation evidence, or settlement authorization. `completed` therefore
does not mean landed. Canonical repository work remains successful only at
`applied`.

## Workflow Configuration

No configuration is needed for ordinary task execution. The built-in workflow
uses `direct` completion, the `default` routing lane, and optional direct-attempt
evidence. Reviews, artifacts, runtime attestations, and the apply queue remain
available through the governed completion modes; direct work does not need them.

Named profiles compose those existing modes with routing and evidence defaults.
For example, an explicitly supplied `workflows.json` can contain:

```json
{
  "default_profile": "simple",
  "profiles": {
    "simple": {},
    "evidenced": {
      "evidence_policy": "required"
    },
    "reviewed": {
      "completion_policy": "reviewed",
      "routing_key": "review"
    },
    "canonical": {
      "completion_policy": "canonical_apply",
      "routing_key": "mutai"
    }
  }
}
```

Use `covey --config ./workflows.json --profile reviewed ...` to select a profile.
If `--profile` is omitted, the file must provide `default_profile`. No file is
discovered implicitly, and `--profile` alone is an error. This format is separate
from any consumer-owned backlog `covey.json` dispatch policy.

Omitted profile fields mean `direct`, `default`, and `optional`, respectively.
The `evidence_policy` setting controls only direct finish/retry/fail receipts;
it never disables the artifact, independent-review, or apply-gate requirements
of a governed mode. A supplied digest must always be valid, even when optional.

Profiles are defaults, not an authorization boundary. Creation flags
`--completion-policy`, `--routing-key`, and `--evidence-policy` override them
for new tasks. The resolved values are stored immutably on each task.
Reopening without the config cannot weaken an existing task, and reusing a
creation idempotency key with different resolved values is a conflict.
Default claim-next, candidate, and availability operations use the profile's
route; explicit routing flags select another exact lane.

Invalid JSON, unknown or duplicate fields/profile names, invalid routes, and
undefined profile selections fail before the CLI opens the database.
Library callers use `Covey::open_with_workflow` and `WorkflowProfile`;
`Covey::open` keeps the simple default. `create_subtask` uses the opened profile,
while `create_work_subtask` takes explicit policies and routing.

Migration 036 preserves existing tasks with required evidence and keeps their
outcome history. Only newly created ordinary tasks get the optional default.
For library consumers, direct outcome request constructors now accept
`Option<String>` evidence, and result records expose an optional digest
(`null` in JSON when absent). Historical evidence-bearing outcomes remain readable.

Migration 038 adds the typed meta-task columns and three side tables, numbers
existing meta tasks in creation order, leaves every other new column NULL, and
parses nothing out of `prompt_text`.

## API Shape

The crate exposes a narrow `Covey` API grouped around:

- session lifecycle: register, ensure, heartbeat, exit
- meta-task lifecycle: submit, complete, annotate, and cancel, plus filtered
  listing and handle lookup
- subtask lifecycle: create with policy/routing, claim by exact route, start,
  finish, retry, fail, abandon, and release claim
- lease lifecycle: renew claim and reservation leases
- artifact publication
- review request and decision
- ready-queue inspection plus atomic apply-claim operations for the apply gate
- reservation request, release, and overlap lookup
- event fetching
- conflict listing and resolution
- status queries and maintenance operations

All mutating requests carry a `session_token`. Ownership-sensitive operations
also require a fence token. Routing keys partition candidate and claim-next
selection; they are coordination selectors, not credentials or authorization.

Session tokens are coordination handles, not a security boundary in the
single-user local deployment model: anyone who can read the store file can
already change it. `meta list` summaries omit the creator session token.
`events list` and `session active-for-principal` return live session tokens by
design, the second so that a principal's next process can find its own active
session. `--read-only` is the enforced write fence.

## Concurrency And Liveness

Covey relies on single-writer transactional serialization in the local deployment model.

- Mutations execute as one transaction or not at all
- Read paths observe committed state
- A writer waits up to 5 s for the store's write lock. A store that stays
  locked answers `StoreBusy` (CLI code `busy`, exit 6) with nothing written,
  so the same call is safe to retry
- Opening a store that is at this binary's schema version runs no migration
  and takes no lock. Opening an older store migrates it under an exclusive lock
  on the sidecar file `<db path>.migrate.lock`, so concurrent openers migrate
  it once; an opener that waits longer than 5 s answers `StoreBusy`. A
  foreign-key violation found by a migration rolls that migration back
- Every successful mutation made with a session token is a liveness signal: it
  refreshes that session's heartbeat and extends the lease of each subtask
  claim the session holds to at least the store's current time plus that
  claim's lease duration. The update appends no event. A replayed call and a
  refused call are not signals, and ready-queue apply claims and reservations
  are not extended
- A session that makes no other call for longer than its lease or the stale
  threshold heartbeats explicitly; `session heartbeat` extends its claims the
  same way and appends a `session_heartbeat` event
- Sessions older than the stale threshold are marked `stale`
- Reservations and apply claims are rejected on command paths once their
  leases expire. A subtask claim is not: a lapsed lease only makes it
  expirable, and its owner keeps it until maintenance or another claim on the
  subtask expires it. Maintenance cleans persisted rows lazily

This keeps safety in the substrate and policy in the orchestrator. Covey does
not poll a route, launch a process, renew a worker session on its behalf, or
decide when more capacity should exist.

## Guarantees And Non-Goals

Covey guarantees safety, ordering, and transactional integrity inside one authoritative local store. It does not guarantee distributed consistency, recovery from manual storage edits, or anything beyond the durability model of the chosen backing store.

If something needs to plan, supervise, merge, message, or perform timed repair,
that is outside Covey. A consumer such as a future Hermes adapter may use the
typed queue APIs, but no Hermes integration or Hermes-specific lifecycle is
part of Covey.

## Observability

There are three intended observation surfaces:

- `event_log` for subscribers
- point-in-time status queries for sessions, subtasks, and meta-tasks
- structured process logs with operation name, redacted actor, duration, result, and affected object ids

The database is authoritative. Logs are for diagnosis.

The third surface is switched on by `COVEY_LOG`:
`COVEY_LOG=off|error|warn|info|debug|trace` installs a line-per-operation
formatter on stderr, without ANSI colours; unset means no log output. Each line
carries the operation name, the redacted actor, the duration, the result, and
the affected object ids.

`covey events list --typed` decodes each event payload into its typed form and
always answers one object, `{ typed_event_count, decode_error_count, items }`.
Each item is `{ "status": "typed", "event": ... }` or
`{ "status": "decode_error", "event": ..., "error": ... }` with the raw event,
so a store holding an old payload shape lists without failing.

## Repository Shape

This crate should stay centered on the core coordination library. Wrapper-specific processes can embed it or expose it over RPC later, but the schema, invariants, and transactional behavior are the real product.

The current internal module map and dependency boundaries are documented in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Integration Model

Covey is embedded by consumer repositories. Lifecycle/scheduler adapters live
in the consuming stack, not in this crate. For example, the mutAI deployment
context wraps Codex lifecycle and tool events into existing Covey CLI commands
plus Authority evidence contracts; those hooks live outside this repository.
Covey remains the owner of `claim-next`, queue `claim-next`, claims, leases,
fences, sessions, reservations, artifacts, reviews, review/apply queue state,
events, conflicts, and lifecycle transitions. Adapters may enforce before local
Codex side effects, but they must not become scheduler, settlement, landing, or
repoops authority.

## Surface

Covey's public surface goes beyond base task tracking. All of the following are
part of the shipped crate today (`src/lib.rs` re-exports the types;
`src/ops/mod.rs` is the operation inventory; `docs/ARCHITECTURE.md` has the
module map):

- **Sessions, meta-tasks, subtasks** with typed completion policies and exact
  routing keys: `direct`, `reviewed`, and `canonical_apply` work, each with
  fenced claims, leases, and attempt receipts
- **Artifacts and digest-bound reviews**: immutable outputs, exact-digest
  verdicts, review subtasks, and follow-up repair
- **Apply queue**: ready-queue items, fenced queue claims, apply-worktree
  state, apply-gate blockers, landing receipts and permissive landing
- **Repoops authority snapshots** (`src/ops/repoops.rs`), runtime attestations,
  and settlement reconcile blockers
- **VCS workspace observation and OpenSpec packet stack projections**
  (`src/ops/vcs_workspace.rs`, `src/ops/vcs_projection.rs`)
- **Current-work projections** for OpenSpec changes (`src/ops/current_work.rs`),
  operator blockers, and OpenSpec archive status/cleanup
- **Reservations, conflicts, and an append-only event log**
- **Import surface**: OpenSpec changes and Better Droid compiled mission packets
  (`src/ops/import/`)
- **Prose intake** for lightweight task ingestion (`src/ops/prose_intake.rs`)
- **Apply-proof verification and sealing** (`src/proof_apply.rs`; CLI
  `proof apply verify/verify-batch/print-contract`)

Keep each area to what it does, not every type. This list is representative,
not exhaustive; the authoritative full public surface is the `lib.rs` re-export
list and `docs/ARCHITECTURE.md`. The library API is the primary interface; the
CLI is transport-thin.

## Verification

The minimum verification path is the repo's standing gates, listed under
[Building](#building): `cargo fmt`, clippy with `-D warnings`, and
`cargo test`. The design is only credible if the suite proves the invariants
above: legal and illegal state transitions, uniqueness constraints, fence
checks, reservation overlap behavior, atomicity, and concurrency smoke.

Covey also ships formal-methods artifacts. The `model/` directory contains
Quint specifications that encode the state machine invariants; `tests/`
replays traces generated from those specs (`tests/quint_trace_replay.rs`,
fixtures under `tests/fixtures/quint/`), plus spec integration/property suites
(`tests/spec_integration.rs`, `tests/spec_prop.rs`). `scripts/run_covey_actor_split_proof.py`
exercises an apply proof end-to-end with worker/reviewer/apply/closer in
separate processes. These are specification and model-check replay harnesses,
not a claim that every production path is formally verified.

## Local CLI

Covey now ships a thin local CLI for direct SQLite-backed testing and exploratory work:

```bash
covey --db ./covey.db session register \
  --agent-principal-id agent-a \
  --agent-instance-id run-1 \
  --role executor
```

The CLI is transport-thin by design:

- it maps directly onto the embedded `Covey` API
- it defaults to JSON when stdout is not a TTY
- `--db` falls back to `COVEY_DB_PATH`. With neither, `./covey.db` is used
  only when it already exists
- `--read-only` opens an existing store without creating or migrating it and
  refuses writes with the `store_read_only` code
- a write command creates and migrates a missing store only at a path named
  by `--db` or `COVEY_DB_PATH`. Every other command against a missing store
  answers `store_not_found` and creates nothing: a command that only reads,
  and any command that would fall back to a `./covey.db` that does not exist
- `--version` prints the version, the short commit, and `-dirty` when built
  from a modified tree

Exit codes are stable:

| Outcome | Exit |
|---|---|
| success | 0 |
| `not_found`, `store_not_found` | 1 |
| `invalid_args` | 2 |
| `permission_denied`, `store_read_only` | 3 |
| `conflict`, `source_link_exists`, `store_migration_required` | 4 |
| `internal_error` | 5 |
| `busy` | 6 |

With JSON output (`--json`, or stdout is not a TTY) every command answers one
envelope. Success goes to stdout:

```json
{"ok": true, "data": {"meta_task_id": "..."}}
```

A refusal goes to stderr, with the exit code from the table:

```json
{"ok": false, "code": "conflict", "reason": "claim_not_held",
 "message": "...", "suggestions": ["..."]}
```

- `code` is the coarse class from the table and decides the exit code
- `reason` is the stable snake_case name of the specific refusal, such as
  `claim_not_held`, `stale_fence_token`, or `session_already_active`; a usage
  error raised by the CLI itself has the reason `invalid_args`. Branch on
  `reason`, not on `message`
- `message` is written for people and may change
- `suggestions` is omitted when empty

`busy` means another writer held the store lock for the whole wait; nothing was
written, so retry the same command with the same idempotency key.

Short help:

```bash
covey --help
```

In JSON mode `--help` answers a payload a program can read, at the root and
under any group or command:

```bash
covey --help --json                      # every group and command
covey subtask claim-next --help --json   # one command
```

- `help_text` is the rendered help
- `target` is the command the help was asked for: `name`, `about`, its own
  `flags`, and its nested `commands`, each with the same four fields
- `global_flags` lists the flags every command accepts
- a flag carries `long` and `required`, and where they apply `value_name`
  (absent for a switch), `help`, `env`, and `possible_values`

The tree is read from the parser's own definitions, so it names exactly the
commands and flags the binary accepts.

Default workflow (no configuration or governance flags), with the store named
once in the environment:

```bash
export COVEY_DB_PATH=./covey.db

# File a task with its first step. kind=work and priority=100 are defaults.
covey --as me meta submit --prompt-text "ship feature" --subtask-title "implement"

# Take and start the work in one call. The default claim lease is 30000 ms.
covey --as me subtask claim-next --start

# Record the result. Evidence is optional unless the task requires it.
covey --as me subtask finish --claim-id <claim> --fence-seq <fence> \
  --summary "implementation complete"
```

`--as PRINCIPAL` names who is acting instead of a session token; every command
that takes `--session-token` takes exactly one of the two, except `import
openspec`: its dry run needs no session and ignores `--as`, and its write
without either is refused by the importer (`invalid_import_destination`). The
command runs as the principal's active session in the role it needs:

- a command that starts work registers that session when the principal has
  none in the role: the `meta` writes, `subtask create`, `retire`,
  `claim-next` and `claim`, `review request`, the `reservation` writes,
  `conflict resolve`, the `import` writes, and `queue enqueue`,
  `reconcile-apply`, `claim-next`, `mark-in-flight`, `supersede`, and
  `record-openspec-archive-status`
- a command that continues work a session already holds only looks the
  session up and answers `not_found` (reason `no_active_session`) when there
  is none: `subtask start`, `finish`, `retry`, `fail`, `abandon`, `claim renew`
  and `release`, `artifact publish`, `review decide` and `permissive-land`,
  `repoops authority-snapshot`, and the remaining `queue` commands that take a
  session
- the `session` commands act on the principal's one active session and ask for
  `--as-role` when it holds several
- under `--read-only` no session is registered

Registering the session is a write of its own that is made before the
command's request is checked, so a command that is then refused leaves the
session registered.

The role is the command's own: orchestrator to plan and file, executor to take
and hold work, reviewer to decide a review, apply gate for the apply queue, and
for `subtask claim` the role that claims that kind of subtask. `--as-role ROLE`
replaces it, for example `--as me --as-role reviewer subtask claim-next` to
take review work. The explicit form stays available: `session register` or
`session ensure` returns a token, and each command takes it as
`--session-token`.

`subtask retry` and `subtask fail` take the same ownership fields, a summary,
and a `--failure-code`. All three accept `--evidence-digest` when needed.
Every call a worker makes as its session also heartbeats the session and
extends its claim, so only a worker that stays silent for longer than its
lease needs `session heartbeat` or `claim renew`. The workflow profile does not
change ownership, expiry, or dependency rules.

`subtask claim-next --start` and `subtask claim --subtask-id <subtask> --start`
claim and start in one transaction: `subtask_claimed` and `subtask_started` are
appended together and the ack is the claim ack. Without `--start` the subtask
stays `claimed` until `subtask start` is called with the claim id and fence.

Every write that takes a session token accepts `--idempotency-key`. When it is
omitted, `subtask start`, `finish`, `retry`, `fail`, `abandon`, and
`claim release` use a key derived from the claim id and fence, so running the
same command again for the same claim replays the first result instead of
acting twice. Every other command generates a fresh key per call.

Maintenance needs no session:

```bash
covey maint expire-claims
covey maint reap-stale --stale-threshold-ms 45000
covey maint prune --older-than-ms 2592000000 --events
```

`maint prune` deletes idempotency rows older than the given age, and with
`--events` event-log rows of that age as well. It answers both counts and
records itself as one `store_pruned` event. A call whose idempotency row is
gone runs again when its caller retries it, so the age has to be longer than
any caller keeps retrying. The age is measured back from the earlier of store
time and the wall clock, so a clock that read ahead cannot make a recent row
look old.

Scheduler read paths are explicit and read-only:

```bash
covey subtask candidates --role executor --limit 50
covey subtask candidates --role executor --routing-key research --limit 50
covey subtask candidates --role reviewer --limit 50
covey queue candidates --limit 50
```

These commands expose exact claimable IDs and ordering facts. Without
`--routing-key` they expose the selected profile's route (`default` when no
config is supplied); an explicit key reads only that exact route. They do not
create claims, advance fences, lease queue items, append events, or perform
lifecycle transitions.

Worklist discovery is also read-only:

```bash
covey meta list --limit 50 --offset 0
```

`meta list` returns a deterministic page of safe meta-task summaries newest
first, ordered by `created_at DESC, meta_task_id DESC`. `--limit` defaults
to 50 and accepts 1–500; `--offset` defaults to 0 and must be non-negative.
Summaries never expose the creator session token, and listing writes no
domain events. Each row also carries the typed tracking fields and side-table
projections described under [Meta-Task Tracking](#meta-task-tracking).

A meta task can carry one typed source backlink: where the intake request
came from, instead of a `Backlink:` line inside `prompt_text`. The link is a
side row (`thread_id`, `received_at`, an absolute `path`, optional `url`,
`origin`, `linked_at`), never a prompt convention.

```bash
# Written with the task at intake: origin=submitted.
covey meta submit --session-token <orch-session> --prompt-text "ship feature" \
  --source-thread-id <thread> --source-received-at <receipt-stamp> \
  --source-path /data/intake/notes.md --source-url https://example.test/thread/7

# Attached later to an existing task: origin=backfilled, method required.
covey meta link-source --session-token <orch-session> --meta-task-id <meta-task> \
  --thread-id <thread> --received-at <receipt-stamp> \
  --path /data/intake/notes.md --method "commander transcribed the message"
```

The three source fields on `meta submit` are all-or-none, and `--source-url`
requires them; a partial set is a usage error. A link is set once: a task that
already has one is refused with the `source_link_exists` error code, and both
writers need the same orchestrator authority as `meta cancel`. `meta status
--json` renders it as `data.meta_task.source_link`, or `null` when the task has
none; the linking session is stored but never rendered. `meta list` renders
the same link as `source_link` on each row.

Apply-queue reconciliation is an explicit write path for operator and scheduler
bootstrap:

```bash
covey queue reconcile-apply --session-token <orch-or-apply-gate-session>
```

It advances approved artifacts to `ready_for_apply` and enqueues missing
ready-for-apply items exactly once.

### Meta-Task Tracking

A meta task carries typed fields, so callers stop encoding them as lines inside
`prompt_text`:

```bash
covey meta submit --session-token <orch-session> --prompt-file notes/task.md \
  --title "ship feature" --urgency high --due 2027-01-31
```

`--title`, `--urgency low|medium|high`, and `--due YYYY-MM-DD` are optional and
stored on the row. `--prompt-text` and `--prompt-file PATH` are the two ways to
supply the prompt; `-` reads it from standard input, one trailing newline is
stripped, and exactly one of the two flags is required.

The store numbers every meta task in creation order and gives it a positive
numeric handle. `#N` names that task: `meta status`, `meta cancel`,
`meta complete`, `meta annotate`, and `meta update` accept `--handle N` (or
`#N`) in place of `--meta-task-id`, and every meta-task row carries `handle`.

```bash
covey meta status --handle 12
covey meta complete --session-token <orch-session> --handle '#12'
covey meta cancel --session-token <orch-session> --handle 12 --closure dropped
```

`meta complete` closes a task and appends one event. It stores closure `done` by
default and refuses a task with open subtasks with the `conflict` code.
`--closure` on `meta cancel` defaults to `dropped`.

`meta update` sets or clears the typed fields of an existing task, whatever
state it is in:

```bash
covey meta update --session-token <orch-session> --handle 12 --urgency high --due 2027-02-15
covey meta update --session-token <orch-session> --handle 12 --clear-due
```

`meta reopen` moves a `completed` direct-only meta task back to `planning`,
clears its `closure`, and appends `meta_task_reopened`. It refuses `cancelled`
tasks and any meta task that owns a `reviewed` or `canonical_apply` subtask:

```bash
covey meta reopen --as me --handle 12
```

`--title`, `--urgency`, and `--due` each have a `--clear-<field>` twin
(`--clear-title`, `--clear-urgency`, `--clear-due`). At least one change is
required, and one call cannot both set and clear a field. The update needs an
orchestrator session, appends one `meta_task_updated` event, and answers the
task's row in the shape `meta list` returns.

`--supersedes ID` is repeatable. Each replaced task is retired in the same
transaction with closure `superseded` unless it already ended, and a task can be
replaced once. An unknown id refuses the whole submit and writes nothing.

```bash
covey meta submit --session-token <orch-session> --prompt-text "ship feature again" \
  --supersedes <meta-task-a> --supersedes <meta-task-b>
```

`--dedupe-key` allows at most one open meta task per key per agent principal:

```bash
covey meta submit --session-token <orch-session> --prompt-text "ship feature" \
  --dedupe-key intake-77
```

While the principal has an open task (`planning` or `active`) under the key, a
repeated key returns that task and writes nothing; the JSON ack then carries
`deduplicated: true`. A task that ended keeps its key for audit and no longer
matches, so the next submission under the key files a new task. Every submit
ack carries `state`, the state of the task it returns.

`--subtask-title TITLE` is repeatable and files one work subtask per title, in
the order given, in the same transaction as the task. Each is the subtask
`subtask create` files without policy flags: the opened workflow profile
decides its completion policy, evidence policy, and routing key.

```bash
covey meta submit --session-token <orch-session> --prompt-text "ship feature" \
  --subtask-title "implement" --subtask-title "write the release note"
```

The ack then lists them as `subtasks: [{ subtask_id, title }]` and reports the
task as `active`; `meta_task_submitted` is followed by one
`work_subtask_created` event per subtask. The list is empty when no title was
given and when a dedupe key resolved the submission to an existing task, which
files nothing.

`meta annotate` writes one annotation from the closed key set `verdict`,
`acked`, `tier`, and `entity`:

```bash
covey meta annotate --session-token <orch-session> --handle 12 --verdict pass
covey meta annotate --session-token <orch-session> --handle 12 --acked true
covey meta annotate --session-token <orch-session> --handle 12 --clear verdict
```

Supply exactly one of `--verdict`, `--acked true|false`, `--tier`, `--entity`, or
`--clear KEY`. An annotation needs an orchestrator session, and `meta status`
shows the current values under `annotations`.

`meta list` pages, filters, and sorts:

```bash
covey meta list --state open --due-before 2027-02-01 --sort due --limit 20
covey meta list --source-thread-id <thread> --dedupe-key intake-77
covey meta list --state open --exclude-tier pi-scratch
covey meta list --tier pi-scratch --compact
```

`--state` accepts `open`, `planning`, `active`, `completed`, and `cancelled`;
`open` means a task that is `planning` or `active`. `--due-before`,
`--source-thread-id`, `--dedupe-key`, `--tier`, and `--exclude-tier` filter
(`--exclude-tier` keeps tasks with no `tier` annotation), and `--sort` accepts
`created_at`, `due`, or `urgency`. `--dedupe-key` lists every task filed under
the key, open or ended. Each row carries `meta_task_id`, `prompt_text`,
`state`, `created_at`, `updated_at`, `title`, `urgency`, `due_on`, `closure`,
`handle`, `dedupe_key`, `source_link`, `annotations`, `subtask_total`, and
`subtask_open`. `--compact` omits `prompt_text` from every row and changes
nothing else, for callers that scan many tasks before reading one. Summary
`updated_at` is the latest update to the parent or any of its subtasks, so
freshness includes child edits even when the parent stays active. This is a
read-time projection; the parent's stored timestamp in `meta status` is unchanged.

To verify activity against read-only database snapshots, build `target/debug/covey`
and run `node scripts/check-meta-activity.mjs DB [DB...]` (Node 22.16+).
`--self-check` exercises valid rows and injected failures; summaries are saved
outside the tree and snapshots are removed.

### Session Ensure

`session ensure` returns the active session the principal holds in the requested
role and registers one when there is none. Sessions the principal holds in
other roles do not matter, so one principal can plan and execute:

```bash
covey session ensure --agent-principal-id me --role orchestrator
covey session ensure --agent-principal-id me --role executor
```

`--agent-instance-id` is optional here and generated when omitted; an existing
session keeps the instance id it was registered with. `session register` always
creates a session and answers `conflict` when the principal already has an
active one in that role. The JSON ack of `session ensure` carries the session
handle and `registered`.

### Subtask Dependencies

`subtask create --depends-on` declares prerequisite subtasks. Repeat the flag
for more than one; a dependency may live in any meta-task and be in any state
that can still satisfy the claim gate.

```bash
covey subtask create --session-token <orch-session> --meta-task-id <meta-task> --title "integrate"
covey subtask create --session-token <orch-session> --meta-task-id <meta-task> \
  --title "integrate" --depends-on <subtask-a> --depends-on <subtask-b>
```

Dependencies gate CLAIMING only: they delay when a subtask becomes claimable and
add no review, evidence, or other requirement. Unknown or self-referential
dependencies are rejected and nothing is created. So is a dependency that can
never satisfy the gate: a `failed` or `abandoned` subtask with no review
follow-up, which includes work abandoned by a cancelled meta task. That refusal
answers `conflict` with the reason `subtask_dependency_unsatisfiable`.
`subtask status` reports the declared edges under `dependencies`, each with the
dependency's state and whether it currently satisfies the claim gate.

A subtask that was created before its dependency ended badly keeps waiting. An
orchestrator removes it with `subtask retire`, which moves an `available`
subtask that nobody holds to `abandoned` and appends one `subtask_retired`
event; work that is claimed is abandoned by its owner instead:

```bash
covey subtask retire --session-token <orch-session> --subtask-id <subtask>
```

### Direct Todo Lifecycle (`update`, `reopen`, `sync`)

Direct work subtasks carry no artifact digest, review verdict, or apply-queue
receipt, so an orchestrator can revise them without leaving the audit trail:

- `covey subtask update --subtask-id <id> [--title ...] [--priority ...]`
  renames or reprioritizes an open `direct` work subtask and appends
  `subtask_updated`. Terminal or governed (`reviewed`/`canonical_apply`)
  subtasks are refused.
- `covey subtask reopen --subtask-id <id>` moves a settled `direct` work
  subtask (`completed`, `abandoned`, or `failed`) back to `available`, preserving
  all prior `subtask_attempt_outcomes` rows and appending `subtask_reopened`. If
  the parent meta task is `completed` and direct-only, it is reopened to
  `active` in the same transaction; `cancelled` parents and governed subtasks
  are refused.
- `covey subtask sync (--handle N | --meta-task-id <id>) --title "step 1" --title "step 2" [--reopen]`
  synchronizes a meta task's open `direct` work subtasks to an ordered title
  list in one transaction: matching open items are kept and reprioritized to
  list order, new items are created before obsolete unheld `available` items are
  retired (so the parent never auto-completes mid-sync), and held items are
  never stolen (reported in `skipped_held`). With `--reopen`, a `completed`
  direct-only meta task is reopened in the same transaction.

### OpenSpec Import

`covey import openspec` maps one OpenSpec change into deterministic Covey task state. For
Better Droid changes, run `better-droid compile <change-id>` first so the change contains the
compiled mission packet set under `.codex/state/better-droid/<change-id>/mission/`.

```bash
covey import openspec --change openspec-covey-importer \
  --project-root /path/to/project --dry-run
covey import openspec --change openspec-covey-importer \
  --project-root /path/to/project --session-token <orch-session>
```

- `openspec:<change-id>` becomes the meta task ID.
- `openspec:<change-id>:<task-id>` becomes each work subtask ID.
- `--dry-run` validates compiled mission artifacts, diffs, and emits the JSON summary without writing records or appending events.
- Write mode requires an active orchestrator `--session-token`.
- Imported subtasks remain `available`; the importer does not claim work, schedule workers, enqueue apply work, mutate OpenSpec files, or touch mutAI runtime state.
- Active claimed subtasks conflict instead of being silently rewritten when their compiled task digest changes.

The importer reads `proposal.md`, `design.md`, `tasks.md`, `specs/*/spec.md`, and the Better
Droid mission artifacts: `mission.json`, `traceability.json`, `validation.json`,
`path-policy.json`, `review-rubric.json`, `assumptions.json`, and `compile-report.json`.
`compile-report.json` must be `status: covey_import_ready`, `import_ready: true`, and
`readiness.covey_import_ready: true`, and it must bind source, artifact, and compiled task
digests. Planning-only packets with `status: planning_ready` are valid planning input but are
not importable live Covey work.

## Project Standard

Covey should stay boring. If it becomes interesting, it is probably taking on responsibilities that belong in the orchestrator, the apply gate, or the execution wrapper.


## Building

This repository builds and tests standalone; there are no workspace or
git-dependency links to other repositories.

```bash
cargo build --workspace --all-targets
cargo test --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

The single binary is `covey` (`cargo run --bin covey -- --help`).

### Vendored dependency: `vendor/better-droid`

`vendor/better-droid` is a snapshot of the Better Droid compiler crate that
produces the compiled mission packets `covey import openspec` consumes. It is
vendored so this repository has no external path or git dependencies. See
`vendor/better-droid/README.md` for the source commit and refresh procedure.

## License

MIT + NO CLAUDE License (MITNC-1.0). See [LICENSE](LICENSE).

The vendored `vendor/better-droid` snapshot is distributed under the same
license terms as the rest of this repository.