import assert from "node:assert/strict";
import { chmod, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { readDesktopMarkdown } from "../src/desktop-import";

test("Desktop import traverses Markdown and explains skipped symlinks, files over 8 MiB, invalid UTF-8 and unreadable entries", async t => {
  const root = await mkdtemp(join(process.env.HOME!, ".tp-desktop-import-"));
  t.after(async () => {
    await chmod(join(root, "roles/locked"), 0o755);
    await rm(root, { recursive: true, force: true });
  });
  await mkdir(join(root, "roles/nested"), { recursive: true });
  await writeFile(join(root, "roles/rd.md"), "# RD");
  await writeFile(join(root, "roles/nested/QA.MD"), "# QA");
  await writeFile(join(root, "roles/notes.txt"), "Invalid Markdown");
  await writeFile(join(root, "roles/big.md"), Buffer.alloc(8 * 1024 * 1024 + 1, 97));
  await writeFile(join(root, "roles/latin1.md"), Buffer.from([0x23, 0x20, 0xe9]));
  await symlink(join(root, "roles/rd.md"), join(root, "roles/link.md"));
  await writeFile(join(root, "roles/secret.md"), "# Unreadable");
  await chmod(join(root, "roles/secret.md"), 0o000);
  await mkdir(join(root, "roles/locked"));
  await chmod(join(root, "roles/locked"), 0o000);
  await writeFile(join(root, "single.md"), "Single file");

  assert.deepEqual(await readDesktopMarkdown([join(root, "roles")]), {
    files: [{ path: join(root, "roles/nested/QA.MD"), content: "# QA" }, { path: join(root, "roles/rd.md"), content: "# RD" }],
    skipped: [
      { path: join(root, "roles/big.md"), reason: "Exceeds 8 MiB limit" },
      { path: join(root, "roles/latin1.md"), reason: "Not valid UTF-8 text" },
      { path: join(root, "roles/link.md"), reason: "Symbolic link skipped" },
      { path: join(root, "roles/locked"), reason: "Read failed: EACCES" },
      { path: join(root, "roles/secret.md"), reason: "Read failed: EACCES" },
    ],
  });
  assert.deepEqual(await readDesktopMarkdown([join(root, "single.md"), join(root, "roles/notes.txt"), join(root, "missing.md")]), {
    files: [{ path: join(root, "single.md"), content: "Single file" }],
    skipped: [
      { path: join(root, "missing.md"), reason: "Read failed: ENOENT" },
      { path: join(root, "roles/notes.txt"), reason: "Not a Markdown file" },
    ],
  });
});
