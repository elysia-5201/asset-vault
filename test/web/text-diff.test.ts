import { test } from "node:test";
import assert from "node:assert/strict";
import { buildSplitRows, computeTextDiff } from "../../apps/web/src/text-diff";

test("computeTextDiff marks added, removed, and inline changed segments", () => {
  const before = [
    "%YAML 1.1",
    "m_Conditions:",
    "- m_ConditionMode: 6",
    "  m_ConditionEvent: YBUniform",
    "  m_EventTreshold: 3",
    "m_Solo: 0",
  ].join("\n");
  const after = [
    "%YAML 1.1",
    "m_Conditions:",
    "- m_ConditionMode: 6",
    "  m_ConditionEvent: YBUniform",
    "  m_EventTreshold: 0",
    "m_Solo: 0",
  ].join("\n");
  const diff = computeTextDiff(before, after, 2);
  assert.equal(diff.added, 1);
  assert.equal(diff.removed, 1);
  assert.equal(diff.unchanged, 5);
  assert.equal(diff.hunks.length, 1);
  assert.equal(diff.hunks[0]?.header, "@@ -3,4 +3,4 @@");

  const del = diff.lines.find((l) => l.kind === "del");
  const add = diff.lines.find((l) => l.kind === "add");
  assert.equal(del?.oldLine, 5);
  assert.equal(add?.newLine, 5);
  assert.deepEqual(del?.spans, [
    { text: "  m_EventTreshold: ", changed: false },
    { text: "3", changed: true },
  ]);
  assert.deepEqual(add?.spans, [
    { text: "  m_EventTreshold: ", changed: false },
    { text: "0", changed: true },
  ]);

  const split = buildSplitRows(diff.lines);
  assert.equal(split[4]?.left?.kind, "del");
  assert.equal(split[4]?.right?.kind, "add");
});

test("computeTextDiff handles new file (before=null) and deleted file (after=null)", () => {
  const addedFile = computeTextDiff(null, "a\nb\n");
  assert.equal(addedFile.added, 2);
  assert.equal(addedFile.removed, 0);
  assert.equal(addedFile.lines.every((l) => l.kind === "add"), true);

  const deletedFile = computeTextDiff("x\ny", null);
  assert.equal(deletedFile.removed, 2);
  assert.equal(deletedFile.added, 0);
  assert.equal(deletedFile.lines.every((l) => l.kind === "del"), true);
});
