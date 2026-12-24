export type FileLinkKindHint = "folder" | "code" | "image" | "file";

export interface ParsedFileLink {
  target: string;
  rawHref: string;
  startLine?: number;
  endLine?: number;
  kindHint: FileLinkKindHint;
}

const BLOCKED_SCHEMES = new Set([
  "file", "http", "https", "mailto", "javascript", "data", "vbscript", "blob", "about",
  "tel", "sms", "ftp", "ftps", "ssh", "sftp", "ws", "wss", "urn", "geo",
  "cid", "mid", "news", "irc", "ircs", "chrome", "edge", "brave", "view-source",
]);

const IMAGE_EXTENSIONS = new Set(["png", "jpg", "jpeg", "gif", "webp", "svg"]);

const CODE_EXTENSIONS = new Set([
  "ts", "tsx", "js", "jsx", "mjs", "cjs", "rs", "py", "go", "java",
  "c", "cc", "cpp", "h", "hpp", "css", "scss", "html", "json", "toml",
  "yaml", "yml", "sh", "sql", "xml",
]);

const KNOWN_EXTENSIONLESS_FILES = new Set([
  "license", "makefile", "readme", "dockerfile", "changelog", "authors",
  "notice", "copying", "patents", "codeowners", "justfile", "procfile",
  "gemfile", "rakefile", "vagrantfile", "brewfile", "hosts",
]);

function parsePositiveInt(raw: string): number | undefined {
  if (!/^\d+$/.test(raw)) return undefined;
  const value = Number(raw);
  return Number.isSafeInteger(value) && value >= 1 ? value : undefined;
}

function parseHashRange(fragment: string): { startLine?: number; endLine?: number } {
  const match = fragment.match(/^L?(\d+)(?:-L?(\d+))?$/);
  if (!match) return {};
  const startLine = parsePositiveInt(match[1]);
  if (startLine === undefined) return {};
  if (match[2] === undefined) return { startLine };
  const endLine = parsePositiveInt(match[2]);
  if (endLine === undefined || endLine < startLine) return {};
  return { startLine, endLine };
}

function stripColonLineRange(path: string): { path: string; startLine?: number; endLine?: number } {
  const rangeMatch = path.match(/^(.+):(\d+)-(\d+)$/);
  if (rangeMatch) {
    const startLine = parsePositiveInt(rangeMatch[2]);
    const endLine = parsePositiveInt(rangeMatch[3]);
    if (startLine !== undefined && endLine !== undefined && endLine >= startLine) {
      return { path: rangeMatch[1], startLine, endLine };
    }
    return { path };
  }
  const colMatch = path.match(/^(.+):(\d+):(\d+)$/);
  if (colMatch) {
    const startLine = parsePositiveInt(colMatch[2]);
    const col = parsePositiveInt(colMatch[3]);
    if (startLine !== undefined && col !== undefined) {
      return { path: colMatch[1], startLine };
    }
    return { path };
  }
  const lineMatch = path.match(/^(.+):(\d+)$/);
  if (lineMatch) {
    const startLine = parsePositiveInt(lineMatch[2]);
    if (startLine !== undefined) {
      return { path: lineMatch[1], startLine };
    }
    return { path };
  }
  return { path };
}

function safeDecodePercent(value: string): string | null {
  try {
    const decoded = decodeURIComponent(value);
    if (/[\u0000-\u001f\u007f]/.test(decoded)) return null;
    return decoded;
  } catch {
    return null;
  }
}

function isKnownExtensionlessFile(name: string): boolean {
  return KNOWN_EXTENSIONLESS_FILES.has(name.toLowerCase());
}

function inferKindHint(path: string, hasLine: boolean): FileLinkKindHint {
  if (!hasLine && (path.endsWith("/") || path === "." || path === "..")) return "folder";
  const trimmed = path.replace(/\/+$/, "");
  if (!trimmed) return "folder";
  const basename = trimmed.split("/").at(-1) ?? "";
  if (!basename || basename === "." || basename === "..") return "folder";
  const dot = basename.lastIndexOf(".");
  if (dot > 0 && dot < basename.length - 1) {
    const ext = basename.slice(dot + 1).toLowerCase();
    if (IMAGE_EXTENSIONS.has(ext)) return "image";
    if (CODE_EXTENSIONS.has(ext)) return "code";
    return "file";
  }
  if (hasLine || basename.startsWith(".") || isKnownExtensionlessFile(basename)) return "file";
  return "folder";
}

function buildResult(
  target: string,
  rawHref: string,
  hintPath: string,
  startLine?: number,
  endLine?: number,
): ParsedFileLink {
  const result: ParsedFileLink = {
    target,
    rawHref,
    kindHint: inferKindHint(hintPath, startLine !== undefined),
  };
  if (startLine !== undefined) result.startLine = startLine;
  if (endLine !== undefined) result.endLine = endLine;
  return result;
}

export function parseFileLink(rawUrl: unknown): ParsedFileLink | null {
  if (typeof rawUrl !== "string") return null;
  if (!rawUrl || !rawUrl.trim() || rawUrl !== rawUrl.trim()) return null;
  if (/[\r\n\t\u0000-\u001f\u007f]/.test(rawUrl)) return null;
  if (rawUrl.startsWith("#")) return null;

  const hashIndex = rawUrl.indexOf("#");
  const withoutHash = hashIndex >= 0 ? rawUrl.slice(0, hashIndex) : rawUrl;
  const fragment = hashIndex >= 0 ? rawUrl.slice(hashIndex + 1) : "";
  if (!withoutHash) return null;

  const hashRange = fragment ? parseHashRange(fragment) : {};

  if (/^file:\/\//i.test(withoutHash)) {
    const rest = withoutHash.slice(7);
    const queryIndex = rest.indexOf("?");
    const withoutQuery = queryIndex >= 0 ? rest.slice(0, queryIndex) : rest;
    let encodedPath: string | null = null;
    if (withoutQuery.startsWith("/")) {
      encodedPath = withoutQuery;
    } else if (/^localhost\//i.test(withoutQuery)) {
      encodedPath = withoutQuery.slice(9);
    } else {
      const slash = withoutQuery.indexOf("/");
      if (!withoutQuery || slash === 0) return null;
      const remotePath = slash > 0 ? withoutQuery.slice(slash) : "";
      const stripped = hashRange.startLine !== undefined ? { path: remotePath } : stripColonLineRange(remotePath);
      const startLine = hashRange.startLine ?? stripped.startLine;
      const endLine = hashRange.startLine !== undefined ? hashRange.endLine : stripped.endLine;
      return buildResult(withoutHash, rawUrl, stripped.path || remotePath, startLine, endLine);
    }

    const stripped = hashRange.startLine !== undefined ? { path: encodedPath } : stripColonLineRange(encodedPath);
    const decoded = safeDecodePercent(stripped.path);
    if (!decoded || !decoded.startsWith("/")) return null;
    const startLine = hashRange.startLine ?? stripped.startLine;
    const endLine = hashRange.startLine !== undefined ? hashRange.endLine : stripped.endLine;
    return buildResult(decoded, rawUrl, decoded, startLine, endLine);
  }

  if (withoutHash.startsWith("//")) return null;

  const schemeMatch = withoutHash.match(/^([A-Za-z][A-Za-z0-9+.-]*):(.*)$/);
  if (schemeMatch) {
    const scheme = schemeMatch[1].toLowerCase();
    const afterColon = schemeMatch[2];
    if (afterColon.startsWith("//") || BLOCKED_SCHEMES.has(scheme)) return null;
    const stripped = stripColonLineRange(withoutHash);
    if (stripped.startLine === undefined || stripped.path !== schemeMatch[1]) return null;
    const hasExtension = schemeMatch[1].includes(".") && !schemeMatch[1].startsWith(".") && !schemeMatch[1].endsWith(".");
    if (!hasExtension && !isKnownExtensionlessFile(schemeMatch[1])) return null;
  }

  const stripped = hashRange.startLine !== undefined ? { path: withoutHash } : stripColonLineRange(withoutHash);
  if (!stripped.path) return null;
  const targetPath = /%[0-9a-fA-F]{2}/.test(stripped.path)
    ? (safeDecodePercent(stripped.path) ?? stripped.path)
    : stripped.path;
  const startLine = hashRange.startLine ?? stripped.startLine;
  const endLine = hashRange.startLine !== undefined ? hashRange.endLine : stripped.endLine;
  return buildResult(targetPath, rawUrl, targetPath, startLine, endLine);
}

export function formatLineBadge(startLine?: number, endLine?: number): string | null {
  if (startLine === undefined) return null;
  return endLine !== undefined && endLine > startLine ? `:${startLine}-${endLine}` : `:${startLine}`;
}
