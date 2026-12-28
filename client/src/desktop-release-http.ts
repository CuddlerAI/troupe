import { prerelease } from "semver";
import { previewMetadata, publicReleaseRepo, releaseRequest, selectPreview, selectRelease, UpdateError, type ReleaseSource } from "./desktop-release";
import { ghDownload, ghReleaseView, MissingAssetError, MissingReleaseError } from "./desktop-release-gh";
import type { DesktopRelease } from "./desktop-updater-api";

class AccessError extends UpdateError {}

const githubSources = new WeakMap<DesktopRelease, { repo: string; viaGh: boolean }>();

async function* httpBytes(url: string, signal: AbortSignal) {
  const origin = new URL(url).origin;
  try {
    for (let hop = 0; hop <= 5; hop++) {
      signal.throwIfAborted();
      const response = await fetch(url, { signal, redirect: "manual" });
      if (response.ok && response.body) {
        const reader = response.body.getReader();
        try {
          for (;;) {
            const chunk = await reader.read();
            if (chunk.done) return;
            yield chunk.value;
          }
        } finally {
          await reader.cancel().catch(() => {});
        }
      }
      await response.body?.cancel();
      const location = response.headers.get("location");
      if (![301, 302, 303, 307, 308].includes(response.status) || !location) {
        const message = "Update server returned HTTP " + response.status + ". Try again later.";
        if ([401, 403, 404].includes(response.status)) throw new AccessError(message);
        throw new UpdateError(message);
      }
      const next = new URL(location, url);
      const local = next.protocol === "http:" && next.origin === origin;
      if (next.username || next.password || (next.protocol !== "https:" && !local)) {
        throw new UpdateError("Update redirects must use HTTPS.");
      }
      url = next.href;
    }
    throw new UpdateError("Too many update redirects.");
  } catch (error) {
    signal.throwIfAborted();
    if (error instanceof UpdateError) throw error;
    throw new UpdateError("Could not reach the update server. Check your network connection and try again.");
  }
}

export async function* releaseBytes(update: DesktopRelease, signal: AbortSignal) {
  const source = githubSources.get(update);
  if (!source?.viaGh) {
    try { return yield* httpBytes(update.downloadUrl, signal); }
    catch (error) {
      if (!source || !(error instanceof AccessError)) throw error;
    }
  }
  yield* ghDownload(source.repo, update.tag, update.asset.filename, signal);
}

async function metadata(bytes: AsyncIterable<Uint8Array>, name = "Release manifest") {
  const chunks: Uint8Array[] = [];
  let size = 0;
  for await (const chunk of bytes) {
    size += chunk.length;
    if (size > 1024 * 1024) throw new UpdateError(name + " is too large.");
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString();
}

function parseJson(text: string): unknown {
  try { return JSON.parse(text); }
  catch { throw new UpdateError("Invalid release manifest."); }
}

type Request = ReturnType<typeof releaseRequest>;

async function checkGhRelease(request: Request, repo: string, signal: AbortSignal) {
  const tag = request.targetTag;
  try {
    const text = await metadata(ghDownload(repo, tag, "release-manifest.json", signal));
    return selectRelease(parseJson(text), request);
  } catch (error) {
    if (!(error instanceof MissingAssetError) || !tag?.startsWith("v") || !prerelease(tag)) throw error;
    const view = await metadata(ghReleaseView(repo, tag, signal), "Release metadata");
    const info = previewMetadata(parseJson(view), tag, request.platform);
    const sums = await metadata(ghDownload(repo, tag, "SHA256SUMS", signal), "SHA256SUMS");
    return selectPreview(info, sums, request);
  }
}

async function checkRelease(request: Request, signal: AbortSignal) {
  let update: DesktopRelease | undefined;
  let viaGh = false;
  try {
    const text = await metadata(httpBytes(request.url, signal));
    update = selectRelease(parseJson(text), request);
  } catch (error) {
    if (!request.repo || !(error instanceof AccessError)) throw error;
    update = await checkGhRelease(request, request.repo, signal);
    viaGh = true;
  }
  if (update && request.repo) githubSources.set(update, { repo: request.repo, viaGh });
  return update;
}

export async function latestRelease(source: ReleaseSource, targetTag: string | undefined, signal: AbortSignal) {
  const request = releaseRequest(source, targetTag);
  try { return await checkRelease(request, signal); }
  catch (error) {
    signal.throwIfAborted();
    const stable = targetTag ? targetTag.startsWith("v") && !prerelease(targetTag) : prerelease(source.currentVersion);
    if (!(error instanceof MissingReleaseError) || !stable || !request.repo || request.repo === publicReleaseRepo) throw error;
    return checkRelease(releaseRequest({ ...source, releaseRepo: publicReleaseRepo }, targetTag), signal);
  }
}
