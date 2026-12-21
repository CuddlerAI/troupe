interface MarkdownEdit {
  text: string;
  start: number;
  end: number;
}

function listLine(line: string) {
  const match = /^(\s*)([-*+]\s+\[[ xX]\]|[-*+]|\d+\.)(?:\s+(.*)|$)/u.exec(line)
    ?? /^(\s*)(>+)\s*(.*)$/u.exec(line);
  if (!match) return null;
  const [, indent, marker, content = ""] = match;
  return { indent, marker, content, prefixLength: match[0].length - content.length };
}

function nextMarker(marker: string) {
  if (marker.includes("[")) return "- [ ]";
  if (marker.endsWith(".")) return `${BigInt(marker.slice(0, -1)) + 1n}.`;
  return marker;
}

function lineEnd(text: string, from: number) {
  const end = text.indexOf("\n", from);
  return end === -1 ? text.length : end;
}

export function editMarkdown(text: string, start: number, end: number, key: string, shiftKey: boolean): MarkdownEdit | null {
  if (key !== "Tab" && !(key === "Enter" && shiftKey && start === end)) return null;
  const first = text.slice(0, start).lastIndexOf("\n") + 1;
  if (key === "Enter") {
    const last = lineEnd(text, start);
    const list = listLine(text.slice(first, last));
    if (!list) return null;
    if (!list.content.trim()) return { text: text.slice(0, first) + text.slice(last), start: first, end: first };
    if (start < first + list.prefixLength) return null;
    const prefix = `\n${list.indent}${nextMarker(list.marker)} `;
    const caret = start + prefix.length;
    return { text: text.slice(0, start) + prefix + text.slice(start), start: caret, end: caret };
  }
  const last = lineEnd(text, Math.max(start, end - 1));
  const lines = text.slice(first, last).split("\n");
  if (!lines.every(line => listLine(line))) return null;
  let offset = first;
  let nextStart = start;
  let nextEnd = end;
  const edited = lines.map(line => {
    const removed = shiftKey ? /^ {0,2}/u.exec(line)![0].length : 0;
    const added = shiftKey ? "" : "  ";
    const delta = (position: number) => position < offset ? 0 : added.length - Math.min(removed, position - offset);
    nextStart += delta(start);
    nextEnd += delta(end);
    offset += line.length + 1;
    return added + line.slice(removed);
  });
  return { text: text.slice(0, first) + edited.join("\n") + text.slice(last), start: nextStart, end: nextEnd };
}
