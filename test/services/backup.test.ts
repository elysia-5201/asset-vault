import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync, readdirSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openDatabase } from "../../apps/server/src/db/migrate";
import { applyPendingRestore, createBackup, listBackups, preflightBackup, queueRestore } from "../../apps/server/src/services/backup";

test("backup captures a consistent database and media tree; restore retains replaced files", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-backup-fixture-"));
  try {
    mkdirSync(join(root, "media", "1"), { recursive: true });
    writeFileSync(join(root, "media", "1", "fixture.jpg"), "original image");
    let db = openDatabase(join(root, "vault.db"));
    db.prepare("INSERT INTO settings(key,value) VALUES (?,?)").run("fixture-setting", "before");
    const created = await createBackup(db, root);
    db.close();

    assert.equal(listBackups(root).backups.length, 1);
    const report = await preflightBackup(root, created.backup.id);
    assert.equal(report.valid, true);
    assert.equal(report.summary.settings, 1);
    assert.equal(report.backup.mediaFiles, 1);

    db = openDatabase(join(root, "vault.db"));
    db.prepare("UPDATE settings SET value='after' WHERE key='fixture-setting'").run();
    db.close();
    writeFileSync(join(root, "media", "1", "fixture.jpg"), "changed image");
    await queueRestore(root, created.backup.id);
    assert.equal(await applyPendingRestore(root, () => {}), true);

    db = openDatabase(join(root, "vault.db"));
    assert.equal((db.prepare("SELECT value FROM settings WHERE key='fixture-setting'").get() as { value: string }).value, "before");
    db.close();
    assert.equal(readFileSync(join(root, "media", "1", "fixture.jpg"), "utf8"), "original image");
    const retained = readdirSync(join(root, "backups")).find(name => name.startsWith("pre-restore-"));
    assert.ok(retained && existsSync(join(root, "backups", retained, "vault.db")));
    assert.equal(existsSync(join(root, "restore-pending.json")), false);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("preflight rejects a backup whose database checksum changed", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-backup-invalid-"));
  try {
    const db = openDatabase(join(root, "vault.db"));
    const created = await createBackup(db, root);
    db.close();
    writeFileSync(join(root, "backups", created.backup.id, "vault.db"), "not a database");
    await assert.rejects(() => preflightBackup(root, created.backup.id), /checksum/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("restore resumes after database publication and retains SQLite sidecars", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-backup-resume-"));
  try {
    mkdirSync(join(root, "media", "1"), { recursive: true });
    writeFileSync(join(root, "media", "1", "fixture.jpg"), "before");
    let db = openDatabase(join(root, "vault.db"));
    db.prepare("INSERT INTO settings(key,value) VALUES (?,?)").run("crash-fixture", "saved");
    const created = await createBackup(db, root); db.close();
    db = openDatabase(join(root, "vault.db"));
    db.prepare("UPDATE settings SET value='changed' WHERE key='crash-fixture'").run(); db.close();
    writeFileSync(join(root, "vault.db-wal"), "old wal sidecar");
    writeFileSync(join(root, "media", "1", "fixture.jpg"), "changed");
    await queueRestore(root, created.backup.id);

    await assert.rejects(() => applyPendingRestore(root, () => {}, { afterComponent: name => { if (name === "vault.db") throw new Error("simulated process interruption"); } }), /simulated process interruption/);
    assert.equal(await applyPendingRestore(root, () => {}), true);
    db = openDatabase(join(root, "vault.db"));
    assert.equal((db.prepare("SELECT value FROM settings WHERE key='crash-fixture'").get() as { value: string }).value, "saved"); db.close();
    assert.equal(readFileSync(join(root, "media", "1", "fixture.jpg"), "utf8"), "before");
    const retained = readdirSync(join(root, "backups")).find(name => name.startsWith("pre-restore-"));
    assert.ok(retained);
    assert.equal(readFileSync(join(root, "backups", retained!, "vault.db-wal"), "utf8"), "old wal sidecar");
    assert.equal(existsSync(join(root, "vault.db-wal")), false);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("preflight rejects same-size media corruption", async () => {
  const root = mkdtempSync(join(tmpdir(), "assetvault-backup-media-"));
  try {
    mkdirSync(join(root, "media", "1"), { recursive: true });
    writeFileSync(join(root, "media", "1", "fixture.jpg"), "same-size");
    const db = openDatabase(join(root, "vault.db"));
    const created = await createBackup(db, root); db.close();
    writeFileSync(join(root, "backups", created.backup.id, "media", "1", "fixture.jpg"), "different");
    await assert.rejects(() => preflightBackup(root, created.backup.id), /media contents or checksums/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
