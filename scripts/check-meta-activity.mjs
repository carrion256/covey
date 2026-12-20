#!/usr/bin/env node
// Requires Node 22.16+ and a built target/debug/covey. Sources are opened read-only.
import assert from "node:assert/strict";
import { DatabaseSync, backup } from "node:sqlite";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { execFileSync } from "node:child_process";

const binary = fileURLToPath(new URL("../target/debug/covey", import.meta.url));

function verify(parents, children, actual) {
  const expected = new Map(parents.map(row => [row.meta_task_id, row.updated_at]));
  for (const row of children) {
    assert(expected.has(row.meta_task_id), "child has no parent");
    expected.set(row.meta_task_id, Math.max(expected.get(row.meta_task_id), row.updated_at));
  }
  assert(Array.isArray(actual), "CLI rows must be an array");
  const seen = new Set();
  for (const row of actual) {
    assert(typeof row?.meta_task_id === "string" && Number.isSafeInteger(row.updated_at));
    assert(!seen.has(row.meta_task_id), "duplicate task");
    seen.add(row.meta_task_id);
    assert.equal(row.updated_at, expected.get(row.meta_task_id), "activity mismatch");
  }
  assert.equal(seen.size, expected.size, "missing tasks");
  const detected = parents.filter(row => expected.get(row.meta_task_id) > row.updated_at).length;
  return { tasks: parents.length, childActivityDetected: detected,
    unchangedControls: parents.length - detected, mismatches: 0 };
}

async function replay(source, directory) {
  const snapshot = join(directory, "snapshot.db");
  const original = new DatabaseSync(source, { readOnly: true });
  try { await backup(original, snapshot); } finally { original.close(); }
  const db = new DatabaseSync(snapshot, { readOnly: true });
  try {
    const parents = db.prepare("SELECT meta_task_id, updated_at FROM meta_tasks").all();
    const children = db.prepare("SELECT meta_task_id, updated_at FROM subtasks").all();
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("COVEY_")));
    Object.assign(env, { HOME: directory, XDG_CONFIG_HOME: join(directory, "config"),
      XDG_CACHE_HOME: join(directory, "cache") });
    const rows = [];
    while (true) {
      const result = JSON.parse(execFileSync(binary, [
        "--db", snapshot, "--read-only", "--json", "meta", "list", "--compact",
        "--limit", "500", "--offset", String(rows.length),
      ], { env, encoding: "utf8", timeout: 30_000, maxBuffer: 16 * 1024 * 1024 }));
      assert.equal(result.ok, true, "CLI request failed");
      assert(Array.isArray(result.data), "CLI page must be an array");
      rows.push(...result.data);
      if (result.data.length < 500) break;
    }
    return { source, ...verify(parents, children, rows) };
  } finally {
    db.close();
    rmSync(snapshot);
  }
}

function selfCheck() {
  const parents = [
    { meta_task_id: "new-child", updated_at: 10 },
    { meta_task_id: "new-parent", updated_at: 30 },
    { meta_task_id: "no-child", updated_at: 20 },
  ];
  const children = [
    { meta_task_id: "new-child", updated_at: 40 },
    { meta_task_id: "new-parent", updated_at: 10 },
  ];
  const actual = parents.map(row => ({ ...row, updated_at: row.meta_task_id === "new-child" ? 40 : row.updated_at }));
  assert.deepEqual(verify(parents, children, actual),
    { tasks: 3, childActivityDetected: 1, unchangedControls: 2, mismatches: 0 });
  assert.throws(() => verify(parents, children, parents), /activity mismatch/);
  assert.throws(() => verify(parents, children, actual.slice(1)), /missing tasks/);
  assert.throws(() => verify(parents, children, [...actual, actual[0]]), /duplicate task/);
  console.log("META_ACTIVITY PASS self-check: 3 valid rows, 3 injected faults rejected");
}

try {
  const sources = process.argv.slice(2);
  if (sources.length === 1 && sources[0] === "--self-check") {
    selfCheck();
  } else {
    assert(sources.length > 0, "usage: node scripts/check-meta-activity.mjs DB [DB...] | --self-check");
    const output = mkdtempSync(join(tmpdir(), "covey-meta-activity-"));
    const results = [];
    for (const source of sources) {
      const directory = mkdtempSync(join(output, "snapshot-"));
      try { results.push(await replay(source, directory)); }
      finally { rmSync(directory, { recursive: true, force: true }); }
    }
    writeFileSync(join(output, "summary.json"), JSON.stringify(results, null, 2) + "\n", { mode: 0o600 });
    console.log(JSON.stringify(results));
    console.log("META_ACTIVITY PASS " + join(output, "summary.json"));
  }
} catch (error) {
  console.error("META_ACTIVITY FAIL: " + error.message);
  process.exitCode = 1;
}
