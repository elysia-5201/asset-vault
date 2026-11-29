export const REPRODUCTION_MANIFEST_BYTES = 8 * 1024 * 1024;

export interface ReproductionEnvironment {
  unityVersion: string | null;
  sdk: Record<string, string>;
}

export interface ReproductionPackage {
  name: string;
  innerPath: string | null;
  importedAt: string;
  sha256: string | null;
}

export interface ReproductionFile {
  guid: string;
  path: string;
  sha256: string | null;
  metaSha256: string | null;
  packageIndex: number | null;
}

export interface ReproductionItem {
  uid: string;
  title: string;
  boothId: string | null;
  packages: ReproductionPackage[];
  files: ReproductionFile[];
}

export interface ProjectReproductionManifest {
  format: "assetvault-project-reproduction";
  version: 1;
  capturedAt: string;
  projectName: string;
  environment: ReproductionEnvironment;
  items: ReproductionItem[];
}

export interface ReproductionFileCheck {
  state: "unchanged" | "changed" | "present" | "missing" | "ambiguous" | "unknown";
  actualPath?: string;
  moved?: boolean;
}

export interface ReproductionPackageCheck {
  state: "exact" | "different" | "missing" | "unknown";
  local?: { itemId: number; assetId: number; path: string };
}

export interface ReproductionRecoverySource {
  assetId: number;
  relPath: string;
  sha256: string;
}

export function isReproductionPackagePath(value: string): boolean {
  return value.length <= 4096 && value.split("::").every((path) =>
    !/^[\\/]|[:\x00-\x1f]/.test(path) && !path.split(/[\\/]/).some((part) => !part || part === "." || part === ".."));
}

export interface ProjectReproductionReport {
  created: boolean;
  manifest: ProjectReproductionManifest;
  environment: ReproductionEnvironment;
  scanComplete: boolean;
  hashLimited: boolean;
  items: {
    itemId: number | null;
    packages: ReproductionPackageCheck[];
    files: ReproductionFileCheck[];
  }[];
}
