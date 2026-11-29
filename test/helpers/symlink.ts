import type { TestContext } from "node:test";
import { symlinkSync } from "node:fs";

/** Create a test symlink, skipping only when the host explicitly denies the capability. */
export function symlinkOrSkip(t: TestContext, target: string, path: string, type?: "file" | "dir" | "junction"): boolean {
  try {
    symlinkSync(target, path, type);
    return true;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "EPERM" || code === "EACCES" || code === "ENOTSUP" || code === "ENOSYS") {
      t.skip(`host does not permit test symlinks (${code})`);
      return false;
    }
    throw error;
  }
}
