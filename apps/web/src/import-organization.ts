import { tHelper } from "./i18n/modules/helpers";

export const IMPORT_ORGANIZATION_KEY = "av.importOrganization.v1";

export interface ImportOrganization {
  mode: "in-place" | "copy";
  destination: string;
  rules: string;
}

export function readImportOrganization(): ImportOrganization {
  try {
    const value = JSON.parse(localStorage.getItem(IMPORT_ORGANIZATION_KEY) ?? "null");
    return {
      mode: value?.mode === "copy" ? "copy" : "in-place",
      destination: typeof value?.destination === "string" ? value.destination : "",
      rules: typeof value?.rules === "string" ? value.rules : "",
    };
  } catch { return { mode: "in-place", destination: "", rules: "" }; }
}

/** Rules use literal filename text => one safe child directory, one per line. */
export function validateImportRules(raw: string): { rules: { match: string; folder: string }[]; error: string | null } {
  const rules: { match: string; folder: string }[] = [];
  for (const [index, line] of raw.split(/\r?\n/).entries()) {
    const text = line.trim();
    if (!text || text.startsWith("#")) continue;
    const parts = text.split("=>");
    const match = parts[0]?.trim() ?? "";
    const folder = parts.slice(1).join("=>").trim();
    const reservedWindowsName = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?$/i.test(folder);
    if (parts.length !== 2 || !match || !folder || folder === "." || folder === ".."
      || /[\\/:*?"<>|\u0000-\u001f]/.test(folder) || /[. ]$/.test(folder) || reservedWindowsName || folder.length > 64) {
      return { rules: [], error: tHelper("importOrg.invalidRuleLine", { line: index + 1 }) };
    }
    rules.push({ match: match.toLocaleLowerCase(), folder });
  }
  return { rules, error: null };
}

export function folderForImportPath(path: string, rules: { match: string; folder: string }[]): string | null {
  const filename = path.split(/[\\/]/).pop()?.toLocaleLowerCase() ?? "";
  return rules.find((rule) => filename.includes(rule.match))?.folder ?? null;
}
