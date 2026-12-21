const forbiddenCharacters = /[\s\\\u0000-\u001f\u007f-\u009f]/;

function parseBrowserUrl(value: unknown): URL | undefined {
  if (typeof value !== "string" || forbiddenCharacters.test(value) || !/^https?:\/\/[^/?#]/i.test(value)) return;
  try {
    const url = new URL(value);
    const host = url.hostname;
    if (!host || host.startsWith(".") || host.includes("..") || url.username || url.password) return;
    return url;
  } catch {
    return;
  }
}

export function safeBrowserUrl(value: unknown): string | undefined {
  return parseBrowserUrl(value)?.href;
}

export function normalizeBrowserInput(raw: string): string | undefined {
  const input = raw.trim();
  if (!input || forbiddenCharacters.test(input)) return;
  if (/^https?:\/\//i.test(input)) return safeBrowserUrl(input);

  const authority = input.split(/[/?#]/, 1)[0];
  const parts = /^(?:\[[^\]]+\]|[^:@[\]]+)(?::(\d+))?$/.exec(authority);
  if (!parts) return;
  const url = parseBrowserUrl("https://" + input);
  if (!url) return;
  const host = url.hostname.replace(/\.$/, "");
  const local = host === "localhost" || host.endsWith(".localhost") || host.endsWith(".local")
    || host.startsWith("[") || /^\d+(?:\.\d+){3}$/.test(host) || (!host.includes(".") && !!parts[1]);
  if (local) return safeBrowserUrl("http://" + input);
  if (host.includes(".")) return url.href;
}
