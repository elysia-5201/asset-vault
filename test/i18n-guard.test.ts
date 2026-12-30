import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { zhCN } from "../apps/web/src/i18n/locales/zh-CN";
import { enUS } from "../apps/web/src/i18n/locales/en-US";
import { jaJP } from "../apps/web/src/i18n/locales/ja-JP";
import { detailMessages } from "../apps/web/src/i18n/modules/detail";
import { workbenchMessages } from "../apps/web/src/i18n/modules/workbench";
import { toolsMessages } from "../apps/web/src/i18n/modules/tools";
import { importScanMessages } from "../apps/web/src/i18n/modules/import_scan";
import { coreMessages } from "../apps/web/src/i18n/modules/categories_core";
import { helpersMessages } from "../apps/web/src/i18n/modules/helpers";
import { shortcutsMessages } from "../apps/web/src/i18n/modules/shortcuts";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

test("main i18n catalogs have 100% key parity across zh-CN, en-US, ja-JP", () => {
  const zhKeys = Object.keys(zhCN).sort();
  const enKeys = Object.keys(enUS).sort();
  const jaKeys = Object.keys(jaJP).sort();
  assert.deepEqual(enKeys, zhKeys, "en-US keys must match zh-CN");
  assert.deepEqual(jaKeys, zhKeys, "ja-JP keys must match zh-CN");

  for (const k of zhKeys) {
    assert.ok((zhCN as Record<string, string>)[k]?.length > 0, `empty zh-CN key: ${k}`);
    assert.ok((enUS as Record<string, string>)[k]?.length > 0, `empty en-US key: ${k}`);
    assert.ok((jaJP as Record<string, string>)[k]?.length > 0, `empty ja-JP key: ${k}`);
  }
});

test("all 6 modular i18n catalogs provide non-empty zh-CN, en-US, ja-JP entries", () => {
  const modules: Record<string, Record<string, Record<string, string>>> = {
    detail: detailMessages,
    workbench: workbenchMessages,
    tools: toolsMessages,
    import_scan: importScanMessages,
    categories_core: coreMessages,
    helpers: helpersMessages,
    shortcuts: shortcutsMessages,
  };
  for (const [modName, dict] of Object.entries(modules)) {
    const keys = Object.keys(dict);
    assert.ok(keys.length > 0, `module ${modName} must not be empty`);
    for (const key of keys) {
      for (const loc of ["zh-CN", "en-US", "ja-JP"]) {
        assert.equal(typeof dict[key]?.[loc], "string", `${modName}.${key}[${loc}] must be string`);
        assert.ok(dict[key]![loc]!.length > 0, `${modName}.${key}[${loc}] must not be empty`);
      }
    }
  }
});

test("no unexpected hardcoded or unicode-escaped CJK UI strings outside i18n/mock/allowlist", () => {
  const webSrc = path.join(ROOT, "apps/web/src");
  // Intentional non-UI data/matching allowlist (facet values, AI provider presets, backend error map, smoke-test exports).
  const ALLOWLIST = new Set([
    "ai-providers.ts",
    "api/http.ts",
    "components/ArchiveView.tsx",
    "components/AvatarWorkbench.tsx",
    "components/CategoryEditor.tsx",
    "components/ItemCardView.tsx",
    "components/ItemDetail.tsx",
    "components/SearchBar.tsx",
    "components/SearchTools.tsx",
    "components/SettingsPanel.tsx",
    "components/UnityMcpPanel.tsx",
  ]);
  const unexpected: string[] = [];

  function walk(dir: string) {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
        continue;
      }
      if (!/\.(ts|tsx)$/.test(entry.name)) continue;
      const rel = path.relative(webSrc, full).split(path.sep).join("/");
      if (rel.startsWith("i18n/") || rel.startsWith("mock/") || rel.startsWith("shared/") || rel.endsWith(".test.ts") || rel.endsWith(".test.tsx")) {
        continue;
      }
      if (ALLOWLIST.has(rel)) continue;
      let text = fs.readFileSync(full, "utf8");
      text = text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/.*$/gm, "$1");
      const lines = text.split(/\r?\n/);
      lines.forEach((line, idx) => {
        if (/[\u4e00-\u9fff]/.test(line) || /\\u[4-9][0-9a-f]{3}/i.test(line)) {
          unexpected.push(`${rel}:${idx + 1}: ${line.trim().slice(0, 100)}`);
        }
      });
    }
  }
  walk(webSrc);
  assert.deepEqual(unexpected, [], `Found unexpected hardcoded CJK UI strings:\n${unexpected.join("\n")}`);
});

test("BOOTH Chrome/Edge extension manifest and _locales have 100% trilingual key parity", () => {
  const extDir = path.join(ROOT, "apps/booth-extension");
  const manifest = JSON.parse(fs.readFileSync(path.join(extDir, "manifest.json"), "utf8"));
  assert.equal(manifest.default_locale, "zh_CN");
  assert.equal(manifest.name, "__MSG_extName__");
  assert.equal(manifest.description, "__MSG_extDesc__");

  const locales = ["zh_CN", "en", "ja"];
  const catalogs = Object.fromEntries(
    locales.map((loc) => [
      loc,
      JSON.parse(fs.readFileSync(path.join(extDir, "_locales", loc, "messages.json"), "utf8")),
    ]),
  );
  const baseKeys = Object.keys(catalogs.zh_CN).sort();
  assert.ok(baseKeys.length >= 40, "expected >=40 extension i18n keys");
  for (const loc of locales) {
    assert.deepEqual(Object.keys(catalogs[loc]).sort(), baseKeys, `extension locale ${loc} keys mismatch`);
    for (const k of baseKeys) {
      assert.ok(typeof catalogs[loc][k]?.message === "string" && catalogs[loc][k].message.length > 0, `empty ${loc}.${k}`);
    }
  }
});
