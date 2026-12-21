import { lstat, readdir, readFile } from "node:fs/promises";
import { extname, join } from "node:path";
import type { DesktopPick } from "./ipc-types";

export type { DesktopPick, PickKind } from "./ipc-types";

const MAX_BYTES = 8 * 1024 * 1024;

export async function readDesktopMarkdown(paths: string[]): Promise<DesktopPick> {
  const picked: DesktopPick = { files: [], skipped: [] };
  const skip = (path: string, reason: string) => picked.skipped.push({ path, reason });
  const failed = (path: string, error: unknown) => skip(path, `Read failed: ${(error as NodeJS.ErrnoException).code ?? error}`);
  async function visit(path: string, chosen: boolean) {
    let info;
    try { info = await lstat(path); } catch (error) { return failed(path, error); }
    if (info.isSymbolicLink()) return skip(path, "Symbolic link skipped");
    if (info.isDirectory()) {
      let names;
      try { names = await readdir(path); } catch (error) { return failed(path, error); }
      for (const name of names) await visit(join(path, name), false);
      return;
    }
    if (!info.isFile() || extname(path).toLowerCase() !== ".md") return chosen ? skip(path, "Not a Markdown file") : undefined;
    if (info.size > MAX_BYTES) return skip(path, "Exceeds 8 MiB limit");
    let bytes;
    try { bytes = await readFile(path); } catch (error) { return failed(path, error); }
    try {
      picked.files.push({ path, content: new TextDecoder("utf-8", { fatal: true }).decode(bytes) });
    } catch {
      skip(path, "Not valid UTF-8 text");
    }
  }
  for (const path of paths) await visit(path, true);
  const byPath = (a: { path: string }, b: { path: string }) => a.path < b.path ? -1 : a.path > b.path ? 1 : 0;
  picked.files.sort(byPath);
  picked.skipped.sort(byPath);
  return picked;
}
