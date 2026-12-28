import { spawn } from "node:child_process";
import { isAbsolute, join } from "node:path";
import { UpdateError, validFilename, validTag } from "./desktop-release";

export class MissingReleaseError extends UpdateError {}
export class MissingAssetError extends UpdateError {}

function ghError(code: number | null, stderr: string) {
  if (code === 4 || /gh auth login|not logged in|HTTP (401|403|404)|bad credentials|permission denied|not accessible|could not resolve to a repository/i.test(stderr)) {
    return new UpdateError("Run gh auth login and check that your account has read access to this repository.");
  }
  if (/^release not found|^no releases found/im.test(stderr)) {
    return new MissingReleaseError("GitHub release was not found. Check the version and repository access.");
  }
  if (/^no assets match the file pattern|^no assets to download/im.test(stderr)) {
    return new MissingAssetError("Release asset was not found. Check the files published for this version.");
  }
  return new UpdateError("GitHub CLI (gh) failed. Check your network and try again.");
}

function ghPaths() {
  const paths = ["gh"];
  const home = process.env.HOME;
  if (home && isAbsolute(home)) paths.push(join(home, ".local/bin/gh"));
  return paths.concat(process.platform === "darwin" ? ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"] : ["/usr/local/bin/gh", "/usr/bin/gh"]);
}

async function* ghBytes(args: string[], signal: AbortSignal) {
  for (const path of ghPaths()) {
    signal.throwIfAborted();
    const child = spawn(path, args, {
      env: { ...process.env, GH_HOST: "github.com", GH_PROMPT_DISABLED: "1" },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let failure: NodeJS.ErrnoException | undefined;
    child.on("error", error => { failure = error; });
    const closed = new Promise<number | null>(resolve => child.once("close", resolve));
    let stderr = "";
    child.stderr.on("data", (chunk: Buffer) => {
      if (stderr.length < 4096) stderr += chunk.toString("utf8", 0, 4096 - stderr.length);
    });
    const stop = () => {
      if (child.pid && child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    };
    signal.addEventListener("abort", stop, { once: true });
    try {
      for await (const chunk of child.stdout) {
        signal.throwIfAborted();
        yield chunk as Buffer;
      }
      const code = await closed;
      signal.throwIfAborted();
      if (failure?.code === "ENOENT" && !child.pid) continue;
      if (failure) throw new UpdateError("Could not run GitHub CLI (gh). Check the executable permissions.");
      if (code !== 0) throw ghError(code, stderr);
      return;
    } finally {
      signal.removeEventListener("abort", stop);
      stop();
      await closed;
    }
  }
  throw new UpdateError("Install GitHub CLI (gh) and run gh auth login to access this release.");
}

export function ghDownload(repo: string, tag: string | undefined, filename: string, signal: AbortSignal) {
  if (tag !== undefined && !validTag(tag)) throw new UpdateError("Invalid release tag.");
  if (!validFilename(filename)) throw new UpdateError("Invalid release asset name.");
  return ghBytes(["release", "download", ...(tag ? [tag] : []), "--repo", repo, "--pattern", filename, "--output", "-"], signal);
}

export function ghReleaseView(repo: string, tag: string, signal: AbortSignal) {
  if (!validTag(tag)) throw new UpdateError("Invalid release tag.");
  return ghBytes(["release", "view", tag, "--repo", repo, "--json", "tagName,body,publishedAt,isDraft,assets"], signal);
}
