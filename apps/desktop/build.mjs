import { build } from "esbuild";
import { fileURLToPath, pathToFileURL } from "node:url";
import { dirname, join, resolve } from "node:path";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";

const here = dirname(fileURLToPath(import.meta.url));
export const repoRoot = join(here, "..", "..");

export function sha256(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

export async function buildDesktopServer(out = join(here, "build"), update) {
  mkdirSync(out, { recursive: true });
  const server = join(out, "server.mjs");
  await build({
    entryPoints: [join(repoRoot, "apps/server/src/server.ts")],
    outfile: server,
    bundle: true,
    platform: "node",
    format: "esm",
    target: "node20",
    external: ["better-sqlite3", "sharp", "7zip-bin", "node-unrar-js", "@img/*", "electron"],
    banner: { js: 'import { createRequire as __avCreateRequire } from "node:module";\nconst require = __avCreateRequire(import.meta.url);' },
  });
  copyFileSync(join(repoRoot, "apps/server/src/db/schema.sql"), join(out, "schema.sql"));
  const pkg = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8"));
  const git = (...args) => execFileSync("git", args, { cwd: repoRoot, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
  let commit = "unknown";
  let dirty = null;
  try {
    commit = git("rev-parse", "HEAD");
    dirty = Boolean(git("status", "--porcelain", "--", "."));
  } catch { /* Source archives can be built without Git metadata. */ }
  const info = {
    version: String(pkg.version),
    commit,
    dirty,
    builtAt: new Date().toISOString(),
    serverSha256: sha256(server),
    platform: process.platform,
    arch: process.arch,
    ...(update ? { update } : {}),
  };
  writeFileSync(join(out, "build-info.json"), JSON.stringify(info, null, 2) + "\n");
  return info;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await buildDesktopServer(undefined, process.env.ASSETVAULT_RELEASE_LABEL);
}
