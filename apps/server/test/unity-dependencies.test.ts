import test from "node:test";
import assert from "node:assert/strict";
import { dependencyKind, normalizeUnityAssetPath, parseUnityDependencyOutput, readUnityDependencyGraph, readUnityDirectDependents, MAX_UNITY_DEPENDENCIES } from "../src/services/unity-dependencies";
import type { UnityMcp } from "../src/services/unity";

const dependencyFixture = [
  "AV_DEPENDENCIES",
  "D|Assets/Characters/Hero.prefab",
  "D|Assets/Materials/Hero.mat",
  "T|Assets/Textures/Hero%20Albedo.png",
  "T|Packages/com.test.shader/Toon.shader",
  "T|Assets/Materials/Hero.mat",
  "D|../Library/secret.bin",
  "junk",
].join("\n");

test("Unity dependency fixture produces unique typed Assets graph nodes", () => {
  const graph = parseUnityDependencyOutput(dependencyFixture, "D:/Projects/Avatar", "Assets/Characters/Hero.prefab");
  assert.deepEqual(graph.nodes, [
    { path: "Assets/Materials/Hero.mat", kind: "material", direct: true },
    { path: "Assets/Textures/Hero Albedo.png", kind: "texture", direct: false },
    { path: "Packages/com.test.shader/Toon.shader", kind: "shader", direct: false },
  ]);
  assert.equal(graph.truncated, false);
  assert.equal(graph.complete, false, "unrecognized rows mean the analysis cannot be definitive");
  assert.equal(graph.evidence, "live-unity-assetdatabase");
});

test("clean Unity dependency output is complete while truncation is partial", () => {
  assert.equal(parseUnityDependencyOutput("AV_DEPENDENCIES\nD|Assets/A.mat", "project", "Assets/Root.prefab").complete, true);
  assert.equal(parseUnityDependencyOutput("AV_DEPENDENCIES\nTRUNCATED", "project", "Assets/Root.prefab").complete, false);
});

test("Unity asset path validation accepts package assets and rejects traversal", () => {
  assert.equal(normalizeUnityAssetPath("Assets/髪/髪.prefab"), "Assets/髪/髪.prefab");
  assert.throws(() => normalizeUnityAssetPath("Assets/../ProjectSettings.asset"), /Assets/);
  assert.equal(normalizeUnityAssetPath("Packages/com.example/item.prefab"), "Packages/com.example/item.prefab");
  assert.throws(() => normalizeUnityAssetPath("/Assets/Hero.prefab"), /Assets/);
});

test("Unity dependency list is capped and dependency kinds are stable", () => {
  const rows = Array.from({ length: MAX_UNITY_DEPENDENCIES + 25 }, (_, index) => `D|Assets/Textures/T${index}.png`).join("\n");
  const graph = parseUnityDependencyOutput(rows, "project", "Assets/Root.prefab");
  assert.equal(graph.nodes.length, MAX_UNITY_DEPENDENCIES);
  assert.equal(graph.truncated, true);
  assert.equal(dependencyKind("Assets/World/Environment.unity"), "scene");
  assert.equal(dependencyKind("Assets/Code/Thing.cs"), "script");
});

test("dependency lookup checks the project in the same invocation as AssetDatabase", async () => {
  let content = dependencyFixture;
  const client = { async csharp(code: string) {
    assert.match(code, /PROJECT_MISMATCH[\s\S]*GetDependencies\(assetPath, false\)[\s\S]*GetDependencies\(assetPath, true\)/);
    return content;
  } } as UnityMcp;
  assert.equal((await readUnityDependencyGraph(client, "D:/Fixture", "Assets/Characters/Hero.prefab")).nodes.length, 3);
  content = "PROJECT_MISMATCH";
  await assert.rejects(readUnityDependencyGraph(client, "D:/Fixture", "Assets/Characters/Hero.prefab"), /工程.*不一致/);
});

test("reverse dependency scan returns direct consumers and explicit candidate coverage", async () => {
  const client = { async csharp(code: string) {
    assert.match(code, /GetAllAssetPaths/);
    assert.match(code, /GetDependencies\(candidate, false\)/);
    assert.match(code, /\.mat/);
    return "AV_REVERSE_DEPENDENCIES\nCOVERAGE|20|20|1\nR|Assets/Materials/Toon.mat";
  } } as UnityMcp;
  const result = await readUnityDirectDependents(client, "D:/Fixture", "Assets/Shaders/Toon.shader");
  assert.equal(result.complete, true);
  assert.equal(result.nodes[0]?.kind, "material");
  assert.equal(result.nodes[0]?.direct, true);
  assert.equal(result.examinedAssets, 20);
  const partial = { async csharp() { return "AV_REVERSE_DEPENDENCIES\nCOVERAGE|5000|9000|0\nTRUNCATED"; } } as unknown as UnityMcp;
  assert.equal((await readUnityDirectDependents(partial, "D:/Fixture", "Assets/Shaders/Toon.shader")).complete, false);
});
