import { test } from "node:test";
import assert from "node:assert/strict";
import { openTempDb, addItem } from "../schema/_db";
import { Repo } from "../../apps/server/src/db/repo";

test("includeUniversal adds only items without avatar links to avatar-scoped queries", () => {
  const t = openTempDb();
  const repo = new Repo(t.db);
  try {
    const first = addItem(t.db, { uid: "avatar-linked", title: "linked" });
    const second = addItem(t.db, { uid: "other-linked", title: "other" });
    const universal = addItem(t.db, { uid: "unlinked", title: "universal" });
    const avatar = repo.createAvatar({ name: "ExampleAvatar" });
    const otherAvatar = repo.createAvatar({ name: "OtherAvatar" });
    repo.setItemAvatars(first, [avatar.id], "manual");
    repo.setItemAvatars(second, [otherAvatar.id], "manual");

    assert.deepEqual(repo.listItems({ avatarIds: [avatar.id] }).items.map((x) => x.id), [first]);
    assert.deepEqual(repo.listItems({ avatarIds: [avatar.id], includeUniversal: true }).items.map((x) => x.id).sort((a, b) => a - b), [first, universal].sort((a, b) => a - b));
    assert.deepEqual(repo.listItems({ avatarIds: [avatar.id, otherAvatar.id], avatarMatch: "all", includeUniversal: true }).items.map((x) => x.id).sort((a, b) => a - b), [universal].sort((a, b) => a - b));
  } finally { t.close(); }
});
