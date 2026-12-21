import { useEffect, useMemo, useState } from "react";
import type { ControlClient } from "./control-client";
import type { FileSuggestion } from "./generated/contract";

interface CachedSearch {
  expires: number;
  result: Promise<FileSuggestion[]>;
}

const caches = new WeakMap<ControlClient, Map<string, CachedSearch>>();
const noFiles: FileSuggestion[] = [];

function fileRows(response: unknown): FileSuggestion[] {
  if (!response || typeof response !== "object" || !("files" in response) || !Array.isArray(response.files)) {
    throw new Error("Invalid workspace file search response.");
  }
  return response.files.filter((file: unknown): file is FileSuggestion => !!file && typeof file === "object"
    && "kind" in file && (file.kind === "file" || file.kind === "directory")
    && "path" in file && typeof file.path === "string" && file.path.length > 0
    && !file.path.startsWith("/") && !file.path.split("/").includes("..") && !/[\0\p{Surrogate}]/u.test(file.path));
}

export function useComposerFileSearch(client: ControlClient, sessionId: string, query: string | null) {
  const request = useMemo(() => query === null ? null : { client, input: { sessionId, query, limit: 30 } }, [client, sessionId, query]);
  const [settled, setSettled] = useState<{ request: NonNullable<typeof request>; result?: FileSuggestion[] }>();
  useEffect(() => {
    if (!request) return;
    const { client, input } = request;
    const cache = caches.get(client) ?? new Map<string, CachedSearch>();
    caches.set(client, cache);
    const key = JSON.stringify([input.sessionId, input.query]);
    let active = true;
    const search = () => {
      const now = Date.now();
      for (const [key, entry] of cache) if (entry.expires <= now) cache.delete(key);
      const hit = cache.get(key) ?? { expires: now + 15_000, result: client.call("conversation.searchFiles", input).then(fileRows) };
      cache.set(key, hit);
      void hit.result.then(result => {
        if (active) setSettled({ request, result });
      }, () => {
        if (cache.get(key) === hit) cache.delete(key);
        if (active) setSettled({ request });
      });
    };
    let timer: ReturnType<typeof setTimeout> | undefined;
    if ((cache.get(key)?.expires ?? 0) > Date.now()) search();
    else timer = setTimeout(search, 120);
    return () => { active = false; clearTimeout(timer); };
  }, [request]);
  const current = settled?.request === request ? settled : undefined;
  return { files: current?.result ?? noFiles, loading: !!request && !current, failed: !!current && !current.result };
}
