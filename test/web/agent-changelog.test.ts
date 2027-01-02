import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  deriveOriginalNameFromBackup,
  extractAgentChangelog,
  partitionTimelineDriftEntries,
  parseSceneBackupFromSummary,
  parseTimeMachineSnapshotFromToolCall,
} from "../../apps/web/src/components/modding/agentChangelog";
import { formatSceneBackupTimestamp } from "../../apps/web/src/components/modding/AgentSceneBackupsDrawer";
import type { AgentMessage } from "../../apps/web/src/types";

function makeAssistantMsg(overrides: Partial<AgentMessage> = {}): AgentMessage {
  return {
    id: 1,
    threadId: 10,
    role: "assistant",
    content: "Done.",
    createdAt: "2026-12-30T00:00:00Z",
    ...overrides,
  };
}

describe("parseSceneBackupFromSummary & deriveOriginalNameFromBackup", () => {
  test("parses zh-CN, en-US, and ja-JP scene backup summaries", () => {
    assert.deepEqual(
      parseSceneBackupFromSummary(
        "已在场景内创建隐藏备份「Manuka(20261231012045)」（原对象：Manuka，支持 Ctrl+Z 撤销）",
      ),
      { backupName: "Manuka(20261231012045)", originalName: "Manuka" },
    );
    assert.deepEqual(
      parseSceneBackupFromSummary(
        'Created hidden scene backup "Kikyo_Dress(20261231012045)_2" for "Kikyo_Dress"',
      ),
      { backupName: "Kikyo_Dress(20261231012045)_2", originalName: "Kikyo_Dress" },
    );
    assert.deepEqual(
      parseSceneBackupFromSummary(
        "「Shinra」の非表示バックアップ「Shinra(20261231012045)」をシーン内に作成しました",
      ),
      { backupName: "Shinra(20261231012045)", originalName: "Shinra" },
    );
    assert.equal(deriveOriginalNameFromBackup("Manuka(20261231012045)"), "Manuka");
    assert.equal(deriveOriginalNameFromBackup("Manuka"), null);
  });
});

describe("parseTimeMachineSnapshotFromToolCall", () => {
  test("parses structured args from auto_time_machine_snapshot", () => {
    assert.deepEqual(
      parseTimeMachineSnapshotFromToolCall({
        name: "auto_time_machine_snapshot",
        ok: true,
        summary: "已拍时间机器快照「AI 修改前 · 01-01 12:30」（420 个文件）",
        args: {
          snapshotId: "snap-abc-123",
          projectId: 7,
          name: "AI 修改前 · 01-01 12:30",
          files: 420,
          createdAt: "2027-01-01T12:30:00Z",
        },
      }),
      {
        snapshotId: "snap-abc-123",
        projectId: 7,
        name: "AI 修改前 · 01-01 12:30",
        files: 420,
        createdAt: "2027-01-01T12:30:00Z",
      },
    );
  });

  test("falls back to parsing legacy JSON preview when args is absent", () => {
    assert.deepEqual(
      parseTimeMachineSnapshotFromToolCall({
        name: "auto_time_machine_snapshot",
        ok: true,
        summary: "Saved snapshot",
        preview: JSON.stringify({
          id: "snap-legacy-9",
          projectId: 3,
          name: "AI 修改前 · 12-31 23:50",
          files: 88,
        }),
      }),
      {
        snapshotId: "snap-legacy-9",
        projectId: 3,
        name: "AI 修改前 · 12-31 23:50",
        files: 88,
      },
    );
  });

  test("returns null for failed, malformed, or unrelated tool calls", () => {
    assert.equal(
      parseTimeMachineSnapshotFromToolCall({
        name: "auto_time_machine_snapshot",
        ok: false,
        summary: "Snapshot failed",
        args: { snapshotId: "s1", projectId: 1, name: "x" },
      }),
      null,
    );
    assert.equal(
      parseTimeMachineSnapshotFromToolCall({
        name: "auto_time_machine_snapshot",
        ok: true,
        summary: "Truncated",
        preview: '{"id":"s1","projectId":1',
      }),
      null,
    );
    assert.equal(
      parseTimeMachineSnapshotFromToolCall({
        name: "unity_fix_materials",
        ok: true,
        summary: "ok",
        args: { snapshotId: "s1", projectId: 1, name: "x" },
      }),
      null,
    );
  });
});

describe("extractAgentChangelog", () => {
  test("returns null for read-only or user messages", () => {
    const userMsg = makeAssistantMsg({ role: "user" });
    assert.equal(extractAgentChangelog(userMsg), null);

    const readonlyMsg = makeAssistantMsg({
      toolCalls: [
        { name: "inspect_unity_avatar", ok: true, summary: "Inspected Manuka" },
        { name: "unity_fix_materials", ok: false, summary: "Blocked in read-only mode" },
      ],
    });
    assert.equal(extractAgentChangelog(readonlyMsg), null);
  });

  test("extracts write operations, Time Machine snapshot, scene backup, deduplicated Unity asset paths, and scene paths", () => {
    const msg = makeAssistantMsg({
      content:
        "已修复 `Assets/Manuka/Materials/Hair.mat` 与 `Assets/Manuka/Materials/Body.mat`，并配置 `Assets/Outfits/Coat.prefab`。",
      toolCalls: [
        {
          name: "auto_time_machine_snapshot",
          label: "写前自动快照",
          ok: true,
          summary: "已拍时间机器快照「AI 修改前 · 01-01 12:30」（512 个文件）",
          args: {
            snapshotId: "snap-512",
            projectId: 4,
            name: "AI 修改前 · 01-01 12:30",
            files: 512,
          },
        },
        {
          name: "unity_backup_avatar_in_scene",
          label: "场景备份",
          ok: true,
          summary: "已在场景内创建隐藏备份「Manuka(20261231012045)」（原对象：Manuka，支持 Ctrl+Z 撤销）",
          args: { targetAvatarName: "Manuka" },
        },
        {
          name: "unity_fix_materials",
          label: "修复材质",
          ok: true,
          summary: "Updated Assets/Manuka/Materials/Hair.mat",
          args: {
            avatarPath: "Manuka/Body",
            materialPaths: ["Assets/Manuka/Materials/Hair.mat"],
          },
        },
      ],
    });

    const cl = extractAgentChangelog(msg);
    assert.ok(cl);
    assert.equal(cl.writes.length, 2);
    assert.deepEqual(cl.timeMachineSnapshot, {
      snapshotId: "snap-512",
      projectId: 4,
      name: "AI 修改前 · 01-01 12:30",
      files: 512,
    });
    assert.deepEqual(cl.sceneBackup, {
      backupName: "Manuka(20261231012045)",
      originalName: "Manuka",
    });
    assert.deepEqual(cl.assetPaths, [
      "Assets/Manuka/Materials/Hair.mat",
      "Assets/Manuka/Materials/Body.mat",
      "Assets/Outfits/Coat.prefab",
    ]);
    assert.deepEqual(cl.scenePaths, ["Manuka", "Manuka/Body"]);
  });

  test("prefers the pre-first-write Time Machine snapshot when multiple snapshots occur in one turn", () => {
    const msg = makeAssistantMsg({
      toolCalls: [
        {
          name: "auto_time_machine_snapshot",
          ok: true,
          summary: "First pre-write snapshot",
          args: { snapshotId: "snap-first", projectId: 2, name: "Before W1", files: 100 },
        },
        {
          name: "unity_fix_materials",
          ok: true,
          summary: "Write 1",
        },
        {
          name: "auto_time_machine_snapshot",
          ok: true,
          summary: "Later snapshot",
          args: { snapshotId: "snap-second", projectId: 2, name: "Before W2", files: 101 },
        },
        {
          name: "unity_modify_blendshapes",
          ok: true,
          summary: "Write 2",
        },
      ],
    });
    const cl = extractAgentChangelog(msg);
    assert.ok(cl);
    assert.equal(cl.timeMachineSnapshot?.snapshotId, "snap-first");
  });
});

describe("formatSceneBackupTimestamp", () => {
  test("formats 14-digit backup timestamps cleanly and preserves non-matching input", () => {
    assert.equal(formatSceneBackupTimestamp("20261231012045"), "2026-12-31 01:20:45");
    assert.equal(formatSceneBackupTimestamp("invalid"), "invalid");
  });
});

test("extractAgentChangelog ignores snapshots captured after the first write", () => {
  const msg = {
    id: 103,
    threadId: 1,
    createdAt: "2027-01-01T00:00:00Z",
    role: "assistant" as const,
    content: "edited then snapshotted",
    toolCalls: [
      {
        name: "unity_fix_materials",
        label: "Modify material",
        ok: true,
        summary: "Updated material",
      },
      {
        name: "auto_time_machine_snapshot",
        label: "Auto snapshot",
        ok: true,
        args: {
          snapshotId: "snap-after-write",
          projectId: 7,
          name: "After first write",
          files: 20,
        },
        summary: "Saved snapshot",
      },
    ],
  };

  const summary = extractAgentChangelog(msg);
  assert.ok(summary);
  assert.equal(summary.timeMachineSnapshot, null);
});


test("extractAgentChangelog parses earliest undoGroup (with preview fallback) and sceneDirty flag", () => {
  const msg = makeAssistantMsg({
    toolCalls: [
      {
        name: "auto_time_machine_snapshot",
        ok: true,
        summary: "Saved snapshot with dirty warning",
        args: { snapshotId: "snap-dirty", projectId: 7, name: "Pre-write", files: 20, sceneDirty: true },
      },
      {
        name: "unity_fix_materials",
        ok: true,
        summary: "Fixed mats",
        undoGroup: 48,
        undoGroupName: "AssetVault: Fix Materials",
      },
      {
        name: "unity_modify_blendshapes",
        ok: true,
        summary: "Modified blendshapes",
        preview: JSON.stringify({ ok: true, undoGroup: 42, undoGroupName: "AssetVault: Modify BlendShapes" }),
      },
    ],
  });

  const cl = extractAgentChangelog(msg);
  assert.ok(cl);
  assert.equal(cl.timeMachineSnapshot?.sceneDirty, true);
  assert.equal(cl.firstUndoGroup, 42);
  assert.equal(cl.firstUndoGroupName, "AssetVault: Modify BlendShapes");
  assert.equal(cl.writes[0]?.undoGroup, 48);
  assert.equal(cl.writes[1]?.undoGroup, 42);
});


test("partitionTimelineDriftEntries separates AI-touched assets and .meta sidecars from other project changes", () => {
  const res = partitionTimelineDriftEntries(
    [
      { path: "./Assets\\Manuka//Materials/hair.mat", kind: "modified" },
      { path: "/Assets/Manuka/Materials/Hair.mat.meta", kind: "modified" },
      { path: "Assets/Scenes/Main.unity", kind: "modified" },
      { path: "Assets/Unrelated/UserScript.cs", kind: "added" },
    ],
    ["Assets/Manuka/Materials/Hair.mat"],
    ["Manuka/Body", "Assets/Scenes/Main.unity"],
  );
  assert.equal(res.aiTouched.length, 3);
  assert.equal(res.otherChanges.length, 1);
  assert.equal(res.otherChanges[0]?.path, "Assets/Unrelated/UserScript.cs");

  const empty = partitionTimelineDriftEntries([], ["Assets/Manuka/Materials/Hair.mat"], []);
  assert.equal(empty.aiTouched.length, 0);
  assert.equal(empty.otherChanges.length, 0);
});
