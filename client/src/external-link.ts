export function externalLink(value: unknown): string | undefined {
  if (typeof value !== "string" || !/^(?:https?:\/\/|mailto:)/i.test(value) || /[\s\\\u0000-\u001f\u007f]/.test(value)) return;
  try {
    return new URL(value).href;
  } catch {
    return;
  }
}

function isForbiddenIpv4(a: number, b: number): boolean {
  return a === 127 || a === 0 || (a === 169 && b === 254);
}

function parseIpv4Octets(host: string): [number, number, number, number] | null {
  const parts = host.split(".");
  if (parts.length !== 4) return null;
  const octets: number[] = [];
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part)) return null;
    const num = Number(part);
    if (num < 0 || num > 255) return null;
    octets.push(num);
  }
  return [octets[0], octets[1], octets[2], octets[3]];
}

function parseIpv6Groups(raw: string): number[] | null {
  if (!raw || raw.includes("%")) return null;
  const doubleColon = raw.split("::");
  if (doubleColon.length > 2) return null;
  const parsePart = (segment: string): number[] | null => {
    if (!segment) return [];
    const tokens = segment.split(":");
    const out: number[] = [];
    for (let i = 0; i < tokens.length; i++) {
      const token = tokens[i];
      if (token.includes(".")) {
        if (i !== tokens.length - 1) return null;
        const ipv4 = parseIpv4Octets(token);
        if (!ipv4) return null;
        out.push((ipv4[0] << 8) | ipv4[1], (ipv4[2] << 8) | ipv4[3]);
      } else {
        if (!/^[0-9a-f]{1,4}$/i.test(token)) return null;
        out.push(parseInt(token, 16));
      }
    }
    return out;
  };
  const head = parsePart(doubleColon[0]);
  if (!head) return null;
  if (doubleColon.length === 1) return head.length === 8 ? head : null;
  const tail = parsePart(doubleColon[1]);
  if (!tail) return null;
  const missing = 8 - head.length - tail.length;
  if (missing < 1) return null;
  return [...head, ...Array<number>(missing).fill(0), ...tail];
}

export function safeHttpsUrl(value: unknown): string | undefined {
  if (typeof value !== "string" || !/^https:\/\//i.test(value) || /[\s\\\u0000-\u001f\u007f]/.test(value)) return;
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    return;
  }
  if (parsed.protocol !== "https:" || parsed.username || parsed.password) return;
  const rawHost = parsed.hostname.toLowerCase();
  if (!rawHost) return;
  if (rawHost.startsWith("[") && rawHost.endsWith("]")) {
    const groups = parseIpv6Groups(rawHost.slice(1, -1));
    if (!groups) return;
    const allZeroPrefix6 = groups[0] === 0 && groups[1] === 0 && groups[2] === 0 && groups[3] === 0 && groups[4] === 0 && groups[5] === 0;
    const isUnspecified = allZeroPrefix6 && groups[6] === 0 && groups[7] === 0;
    const isLoopback = allZeroPrefix6 && groups[6] === 0 && groups[7] === 1;
    const isLinkLocal = (groups[0] & 0xffc0) === 0xfe80;
    if (isUnspecified || isLoopback || isLinkLocal) return;
    const isV4Mapped = groups[0] === 0 && groups[1] === 0 && groups[2] === 0 && groups[3] === 0 && groups[4] === 0 && groups[5] === 0xffff;
    const isV4Translated = groups[0] === 0 && groups[1] === 0 && groups[2] === 0 && groups[3] === 0 && groups[4] === 0xffff && groups[5] === 0;
    if ((isV4Mapped || isV4Translated || allZeroPrefix6) && isForbiddenIpv4(groups[6] >> 8, groups[6] & 0xff)) return;
    return parsed.href;
  }
  if (rawHost.startsWith(".") || rawHost.includes("..")) return;
  const host = rawHost.replace(/\.+$/, "");
  if (!host || host === "localhost" || host.endsWith(".localhost")) return;
  const ipv4 = parseIpv4Octets(host);
  if (ipv4 && isForbiddenIpv4(ipv4[0], ipv4[1])) return;
  return parsed.href;
}

export function externalClickAction(target: Element): { channel: "board:openExternal" | "markdown:openExternal"; href: string } | null {
  const external = target.closest<HTMLAnchorElement>('a[data-external-link="true"][href]');
  if (external) return { channel: "board:openExternal", href: external.href };
  const markdown = target.closest<HTMLAnchorElement>(".markdown-content a[href]");
  if (markdown) return { channel: "markdown:openExternal", href: markdown.href };
  return null;
}
