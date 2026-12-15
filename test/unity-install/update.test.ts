import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  buildUnityMcpPackageUrl, compareSemver, normalizeMcpVersion, UNITY_MCP_PACKAGE_ID,
} from "../../apps/server/src/services/unity-install-core";
import {
  applyPreview, checkLatestUnityMcpRelease, createPreview, rollbackOperation, type UnityInstallDeps,
} from "../../apps/server/src/services/unity-install";
import { statusInstall } from "../../apps/server/src/services/unity-install-probe";

let root: string;
let dataDir: string;
let projectDir: string;

function makeProject(manifestDeps: Record<string, string>): string {
  const dir = mkdtempSync(join(root, "proj-"));
  mkdirSync(join(dir, "Packages"), { recursive: true });
  mkdirSync(join(dir, "ProjectSettings"), { recursive: true });
  writeFileSync(join(dir, "ProjectSettings", "ProjectVersion.txt"), "m_EditorVersion: 2022.3.22f1\n");
  writeFileSync(
    join(dir, "Packages", "manifest.json"),
    JSON.stringify({ dependencies: manifestDeps }, null, 2) + "\n",
  );
  return dir;
}

function makeDeps(): UnityInstallDeps {
  return {
    dataDir,
    repo: { getSetting: () => "" },
    execFile: async () => ({ stdout: "ok 1.0.0" }),
  };
}

before(() => {
  root = mkdtempSync(join(tmpdir(), "av-mcp-update-test-"));
  dataDir = join(root, "data");
  projectDir = makeProject({
    [UNITY_MCP_PACKAGE_ID]: buildUnityMcpPackageUrl("9.5.0"),
  });
});

after(() => {
  try { rmSync(root, { recursive: true, force: true }); } catch { /* best effort */ }
});

test("normalizeMcpVersion & compareSemver validate strictly and reject arbitrary URLs", () => {
  assert.equal(normalizeMcpVersion("v10.2.1"), "10.2.1");
  assert.equal(normalizeMcpVersion("10.0.0-beta.1"), "10.0.0-beta.1");
  assert.equal(normalizeMcpVersion("https://evil.com/repo.git"), null);
  assert.equal(normalizeMcpVersion("10.0.0 && rm -rf /"), null);
  assert.equal(compareSemver("10.1.0", "10.0.0") > 0, true);
  assert.equal(compareSemver("9.5.0", "10.0.0") < 0, true);
  assert.equal(compareSemver("10.0.0", "v10.0.0"), 0);
});

test("preview, update to newer targetVersion, status reflects new version, and rollback restores old version", async () => {
  const deps = makeDeps();
  const beforeStatus = statusInstall(deps, projectDir, { targetVersion: "10.3.0" });
  assert.equal(beforeStatus.currentVersion, "9.5.0");
  assert.equal(beforeStatus.targetVersion, "10.3.0");
  assert.equal(beforeStatus.config, "not_applied");

  const preview = await createPreview(deps, projectDir, { targetVersion: "v10.3.0" });
  assert.equal(preview.package.change, "replace");
  assert.equal(preview.package.targetVersion, "10.3.0");
  assert.equal(preview.package.targetUrl, buildUnityMcpPackageUrl("10.3.0"));
  assert.match(preview.diff, /#v9\.5\.0/);
  assert.match(preview.diff, /#v10\.3\.0/);

  const applied = await applyPreview(deps, { previewId: preview.previewId, confirm: true, confirmReplace: true });
  assert.equal(applied.status, "config_applied");
  assert.ok(applied.operationId);

  const manifestAfter = readFileSync(join(projectDir, "Packages", "manifest.json"), "utf8");
  assert.ok(manifestAfter.includes("#v10.3.0"));
  assert.equal(statusInstall(deps, projectDir, { targetVersion: "10.3.0" }).config, "applied");

  const rolled = rollbackOperation(deps, applied.operationId);
  assert.equal(rolled.status, "rolled_back");
  const manifestRolled = readFileSync(join(projectDir, "Packages", "manifest.json"), "utf8");
  assert.ok(manifestRolled.includes("#v9.5.0"));
});

test("checkLatestUnityMcpRelease handles GitHub release, tags fallback, and offline fallback", async () => {
  const fromRelease = await checkLatestUnityMcpRelease({
    refresh: true,
    fetchImpl: (async () => new Response(JSON.stringify({
      tag_name: "v10.4.2",
      published_at: "2026-12-01T00:00:00Z",
      html_url: "https://github.com/CoplayDev/unity-mcp/releases/tag/v10.4.2",
      body: "Release notes",
    }), { status: 200 })) as typeof fetch,
  });
  assert.equal(fromRelease.source, "release");
  assert.equal(fromRelease.latestVersion, "10.4.2");

  const fromWebRedirect = await checkLatestUnityMcpRelease({
    refresh: true,
    fetchImpl: (async (url) => {
      if (String(url).includes("api.github.com")) return new Response("rate limit exceeded", { status: 403 });
      return new Response(null, {
        status: 302,
        headers: { location: "https://github.com/CoplayDev/unity-mcp/releases/tag/v10.6.1" },
      });
    }) as typeof fetch,
  });
  assert.equal(fromWebRedirect.source, "release");
  assert.equal(fromWebRedirect.latestVersion, "10.6.1");

  let call = 0;
  const fromTag = await checkLatestUnityMcpRelease({
    refresh: true,
    fetchImpl: (async (url) => {
      call++;
      if (String(url).includes("releases/latest")) return new Response("not found", { status: 404 });
      return new Response(JSON.stringify([{ name: "v9.9.0" }, { name: "v10.5.0" }, { name: "not-a-ver" }]), { status: 200 });
    }) as typeof fetch,
  });
  assert.equal(fromTag.source, "tag");
  assert.equal(fromTag.latestVersion, "10.5.0");

  const fromGitTags = await checkLatestUnityMcpRelease({
    refresh: true,
    fetchImpl: (async () => new Response("rate limited", { status: 403 })) as typeof fetch,
    gitTagsImpl: async () => ["v9.8.0", "v10.7.0", "draft"],
  });
  assert.equal(fromGitTags.source, "tag");
  assert.equal(fromGitTags.latestVersion, "10.7.0");

  const offline = await checkLatestUnityMcpRelease({
    refresh: true,
    fetchImpl: (async () => { throw new Error("network down"); }) as typeof fetch,
  });
  assert.equal(offline.source, "fallback");
  assert.equal(offline.latestVersion, null);
  assert.ok(offline.error);
});
