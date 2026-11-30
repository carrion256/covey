-- Settlement invariants and age-scan indexes.
--
-- A subtask in a detached state holds nothing: `available` is claimable again,
-- `applied`, `completed`, `failed`, `abandoned` and `decided` are settled. The
-- engine writes those states without a claim on every path it owns, but rows
-- written before the invariant was stated can still point at a held claim. The
-- repair below releases that claim and drops the dangling pointers, then
-- triggers keep the invariant inside every later write transaction.
--
-- SQLite cannot add a CHECK to an existing table, and rebuilding `subtasks`
-- here would rebuild a parent table inside the migration transaction with its
-- children (claims, reviews, artifacts, ready_queue, ...) still referencing it.
-- Triggers enforce the same law without touching the table definition.

-- Store time can run ahead of the wall clock after a clock correction, and a
-- typed row refuses `updated_at < created_at`. `MAX` keeps the repair from
-- dating a repaired row earlier than the row it repairs.
UPDATE claims
SET state = 'released',
    updated_at = MAX(updated_at, CAST(strftime('%s','now') AS INTEGER) * 1000)
WHERE state = 'held'
  AND subtask_id IN (
      SELECT subtask_id
      FROM subtasks
      WHERE state IN ('available', 'applied', 'completed', 'failed', 'abandoned', 'decided')
  );

UPDATE subtasks
SET current_claim_id = NULL,
    updated_at = MAX(updated_at, CAST(strftime('%s','now') AS INTEGER) * 1000)
WHERE current_claim_id IS NOT NULL
  AND state IN ('available', 'applied', 'completed', 'failed', 'abandoned', 'decided');

UPDATE sessions
SET active_subtask_id = NULL,
    updated_at = MAX(updated_at, CAST(strftime('%s','now') AS INTEGER) * 1000)
WHERE active_subtask_id IN (
    SELECT subtask_id
    FROM subtasks
    WHERE state IN ('available', 'applied', 'completed', 'failed', 'abandoned', 'decided')
);

CREATE TRIGGER subtasks_detached_state_claim_guard_insert
BEFORE INSERT ON subtasks
WHEN NEW.current_claim_id IS NOT NULL
 AND NEW.state IN ('available', 'applied', 'completed', 'failed', 'abandoned', 'decided')
BEGIN
    SELECT RAISE(ABORT, 'detached subtask state must not hold a claim');
END;

CREATE TRIGGER subtasks_detached_state_claim_guard_update
BEFORE UPDATE OF state, current_claim_id ON subtasks
WHEN NEW.current_claim_id IS NOT NULL
 AND NEW.state IN ('available', 'applied', 'completed', 'failed', 'abandoned', 'decided')
BEGIN
    SELECT RAISE(ABORT, 'detached subtask state must not hold a claim');
END;

-- An operator blocker is either open with no resolution metadata, or resolved
-- with all three resolution columns. The typed row already refuses the other
-- shapes on construction; these triggers make the law hold for any writer.
CREATE TRIGGER operator_blockers_resolution_coherence_insert
BEFORE INSERT ON operator_blockers
BEGIN
    SELECT RAISE(ABORT, 'operator blocker state must be open or resolved')
    WHERE NEW.state IS NULL OR NEW.state NOT IN ('open', 'resolved');
    SELECT RAISE(ABORT, 'open operator blocker must not carry resolution metadata')
    WHERE NEW.state = 'open'
      AND (NEW.resolved_reason IS NOT NULL
           OR NEW.resolved_by_session IS NOT NULL
           OR NEW.resolved_at IS NOT NULL);
    SELECT RAISE(ABORT, 'resolved operator blocker must carry resolution metadata')
    WHERE NEW.state = 'resolved'
      AND (NEW.resolved_reason IS NULL
           OR NEW.resolved_by_session IS NULL
           OR NEW.resolved_at IS NULL);
END;

CREATE TRIGGER operator_blockers_resolution_coherence_update
BEFORE UPDATE OF state, resolved_reason, resolved_by_session, resolved_at ON operator_blockers
BEGIN
    SELECT RAISE(ABORT, 'operator blocker state must be open or resolved')
    WHERE NEW.state IS NULL OR NEW.state NOT IN ('open', 'resolved');
    SELECT RAISE(ABORT, 'open operator blocker must not carry resolution metadata')
    WHERE NEW.state = 'open'
      AND (NEW.resolved_reason IS NOT NULL
           OR NEW.resolved_by_session IS NOT NULL
           OR NEW.resolved_at IS NOT NULL);
    SELECT RAISE(ABORT, 'resolved operator blocker must carry resolution metadata')
    WHERE NEW.state = 'resolved'
      AND (NEW.resolved_reason IS NULL
           OR NEW.resolved_by_session IS NULL
           OR NEW.resolved_at IS NULL);
END;

-- Pruning deletes by age from both tables, so each age predicate gets an index.
CREATE INDEX IF NOT EXISTS idx_event_log_created_at ON event_log(created_at);

CREATE INDEX IF NOT EXISTS idx_mutation_idempotency_created_at
ON mutation_idempotency(created_at);

-- Created by 024, dropped with the table 033 rebuilt and never recreated. The
-- change-scoped lookup has been scanning since.
CREATE INDEX IF NOT EXISTS idx_openspec_archive_status_change_state
ON openspec_archive_status(openspec_change_id, state, updated_at);
