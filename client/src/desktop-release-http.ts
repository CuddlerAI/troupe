import { releaseRequest, selectRelease, UpdateError, type ReleaseSource } from "./desktop-release";

export async function* releaseBytes(url: string, signal: AbortSignal) {
  const origin = new URL(url).origin;
  try {
    for (let hop = 0; hop <= 5; hop++) {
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
        throw new UpdateError("Update server returned HTTP " + response.status + ". Try again later.");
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

export async function latestRelease(source: ReleaseSource, targetTag: string | undefined, signal: AbortSignal) {
  const request = releaseRequest(source, targetTag);
  const chunks: Uint8Array[] = [];
  let size = 0;
  for await (const chunk of releaseBytes(request.url, signal)) {
    size += chunk.length;
    if (size > 1024 * 1024) throw new UpdateError("Release manifest is too large.");
    chunks.push(chunk);
  }
  let data: unknown;
  try { data = JSON.parse(Buffer.concat(chunks).toString()); }
  catch { throw new UpdateError("Invalid release manifest."); }
  return selectRelease(data, request);
}
