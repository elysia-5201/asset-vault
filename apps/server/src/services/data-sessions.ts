import { randomUUID } from "node:crypto";
import { lstatSync, mkdirSync, readdirSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/** Every live database connection advertises itself, including secondary HTTP instances. */
export function openDataSession(dataDir: string) {
  const dir = join(dataDir, "sessions");
  mkdirSync(dir, { recursive: true });
  if (!lstatSync(dir).isDirectory()) throw new Error("无法验证素材库的会话目录。");
  const name = process.pid + "-" + randomUUID();
  const path = join(dir, name);
  writeFileSync(path, "", { flag: "wx" });

  return {
    hasOtherSession() {
      for (const other of readdirSync(dir)) {
        if (other === name) continue;
        const match = /^([1-9]\d*)-[0-9a-f-]{36}$/.exec(other);
        if (!match) continue;
        const pid = Number(match[1]);
        if (!Number.isSafeInteger(pid)) continue;
        try { process.kill(pid, 0); return true; }
        catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ESRCH") return true;
          try { unlinkSync(join(dir, other)); } catch { /* another process may have cleaned this up */ }
        }
      }
      return false;
    },
    release() { try { unlinkSync(path); } catch { /* stale dead-process sessions are pruned on next startup */ } },
  };
}
