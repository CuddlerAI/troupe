import { createElement, Fragment, useState, type ReactNode } from "react";
import { externalLink } from "./external-link";
import type { Pane } from "./generated/contract";

type RenderText = (text: string) => ReactNode;
const plainText: RenderText = text => text;

function paneMentions(panes: Pane[], open?: (pane: Pane) => void): RenderText {
  if (!open || !panes.length) return plainText;
  const names = new Map<string, Pane>();
  for (const pane of panes) {
    if (pane.name.trim()) names.set(pane.name.trim(), pane);
    if (pane.role?.agent.trim()) names.set(pane.role.agent.trim(), pane);
  }
  const alternatives = [...names.keys()].sort((a, b) => b.length - a.length)
    .map(name => name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  if (!alternatives.length) return plainText;
  const pattern = new RegExp("(?<![A-Za-z0-9_-])(" + alternatives.join("|") + ")(?![A-Za-z0-9_-])", "g");
  return text => text.split(pattern).map((part, index) => index % 2 === 0 ? part :
    <button key={index} type="button" className="inline-mention" onClick={() => open(names.get(part)!)}>{part}</button>);
}

type InlineNode = string | { tag: "code"; text: string } | { tag: "br" }
  | { tag: "a" | "strong" | "em" | "del"; children: InlineNode[]; href?: string };

function hasLink(node: InlineNode): boolean {
  return typeof node !== "string" && (node.tag === "a" || ("children" in node && node.children.some(hasLink)));
}

const inlineToken = /\\([\\`*_[\]~|])|(?<!`)(`+)(?!`)([\s\S]*?)(?<!`)\2(?!`)|\[(?!\])|\](?:\(((?:[^()\s]|\([^()\s]*\))*)\))?|\*+|__|~~|( {2,}|\\)\n|\n/g;

function inlineNodes(text: string) {
  const root: InlineNode[] = [];
  const stack = [{ marker: "", children: root }];
  const top = () => stack[stack.length - 1];
  const open = (marker: string) => {
    if (stack.length === 32 || marker.length > 64) top().children.push(marker);
    else stack.push({ marker, children: [] });
  };
  const unwrap = () => {
    const { marker, children } = stack.pop()!;
    top().children.push(marker);
    for (const child of children) top().children.push(child);
  };
  const matchingOpener = (run: string, canOpen: boolean) => {
    let trailingMatch = -1;
    for (let i = stack.length - 1; i > 0; i--) {
      const marker = stack[i].marker;
      if (marker === "[") break;
      if (marker[0] !== run[0]) continue;
      if (marker.length >= 2 && run.length >= 2) return i;
      if (marker.length % 2 && run.length % 2) return i;
      if (!canOpen && marker.length === 1 && trailingMatch < 0) trailingMatch = i;
    }
    return trailingMatch;
  };
  let cursor = 0;
  for (const match of text.matchAll(inlineToken)) {
    const [token, escaped, ticks, code, url, hardBreak] = match;
    const start = match.index!;
    if (start > cursor) top().children.push(text.slice(cursor, start));
    cursor = start + token.length;
    if (escaped) top().children.push(escaped);
    else if (ticks) top().children.push({ tag: "code", text: code.replace(/\n/g, " ") });
    else if (token.endsWith("\n")) top().children.push(hardBreak ? { tag: "br" } : " ");
    else if (token === "[") open(token);
    else if (token.startsWith("]")) {
      if (!stack.some(frame => frame.marker === "[")) {
        top().children.push(token);
        continue;
      }
      while (top().marker !== "[") unwrap();
      const href = externalLink(url);
      if (href && !top().children.some(hasLink)) {
        const label = stack.pop()!.children;
        top().children.push({ tag: "a", href, children: label });
      } else {
        unwrap();
        top().children.push(token);
      }
    } else {
      const before = text[start - 1] ?? " ";
      const after = text[cursor] ?? " ";
      const canOpen = !/\s/.test(after) && (token !== "__" || !/\w/.test(before));
      let remaining = token;
      while (!/\s/.test(before) && remaining) {
        const i = matchingOpener(remaining, canOpen);
        if (i < 0) break;
        const opening = stack[i];
        const width = Math.min(2, opening.marker.length, remaining.length);
        while (stack.length - 1 > i) unwrap();
        const tag = remaining.startsWith("~~") ? "del" : width === 1 ? "em" : "strong";
        const node: InlineNode = { tag, children: opening.children };
        remaining = remaining.slice(width);
        opening.marker = opening.marker.slice(width);
        if (opening.marker) {
          opening.children = [node];
        } else {
          stack.pop();
          top().children.push(node);
        }
      }
      if (!remaining) continue;
      if (canOpen) open(remaining);
      else top().children.push(remaining);
    }
  }
  if (cursor < text.length) top().children.push(text.slice(cursor));
  while (stack.length > 1) unwrap();
  return root;
}

function renderInline(nodes: InlineNode[], renderText: RenderText): ReactNode {
  return nodes.map((node, index) => {
    if (typeof node === "string") return <Fragment key={index}>{renderText(node)}</Fragment>;
    if (node.tag === "code") return <code key={index}>{node.text}</code>;
    if (node.tag === "br") return <br key={index} />;
    if (node.tag === "a") return <a key={index} href={node.href} target="_blank" rel="noopener noreferrer">
      {renderInline(node.children, plainText)}</a>;
    return createElement(node.tag, { key: index }, renderInline(node.children, renderText));
  });
}

function inline(text: string, renderText: RenderText): ReactNode {
  return renderInline(inlineNodes(text), renderText);
}

function CodeBlock({ language, code }: { language: string; code: string }) {
  const [status, setStatus] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(code);
      setStatus("Copied");
    } catch {
      setStatus("Copy failed");
    }
  }
  return <div className="markdown-code-block">
    <div className="markdown-code-toolbar">
      <span>{language}</span><button className="btn btn-xs" type="button" onClick={copy}>Copy</button>
      {status && <span role="status">{status}</span>}
    </div>
    <pre><code>{code}</code></pre>
  </div>;
}

const heading = /^ {0,3}(#{1,6})(?:\s+|$)(.*)$/;
const fence = /^ {0,3}(`{3,})([^`]*)$/;
const quote = /^ {0,3}> ?/;
const rule = /^ {0,3}([-*_])(?: *\1){2,} *$/;
const listItem = /^( {0,3})([-+*]|\d{1,9}\.)( +)(.*)$/;
type Alignment = "left" | "center" | "right" | undefined;

function cells(line: string) {
  const row = line.trim().replace(/^\||(?<!\\)\|$/g, "");
  return row.split(/(?<!\\)\|/).map(cell => cell.trim().replace(/\\\|/g, "|"));
}

function tableAlignment(header: string, delimiter?: string): Alignment[] | undefined {
  if (!delimiter || !header.includes("|") || !delimiter.includes("|")) return;
  const columns = cells(delimiter);
  if (columns.length !== cells(header).length || !columns.every(column => /^:?-+:?$/.test(column))) return;
  return columns.map(column => {
    if (column.endsWith(":")) return column.startsWith(":") ? "center" : "right";
    return column.startsWith(":") ? "left" : undefined;
  });
}

function Table({ header, rows, align, renderText }: { header: string; rows: string[]; align: Alignment[]; renderText: RenderText }) {
  const renderRow = (line: string, tag: "th" | "td") => {
    const values = cells(line);
    return align.map((textAlign, index) => createElement(tag, { key: index, style: { textAlign } }, inline(values[index] ?? "", renderText)));
  };
  return <div className="markdown-table-wrap"><table>
    <thead><tr>{renderRow(header, "th")}</tr></thead>
    <tbody>{rows.map((row, index) => <tr key={index}>{renderRow(row, "td")}</tr>)}</tbody>
  </table></div>;
}

function startsBlock(line: string, next: string | undefined) {
  return !line.trim() || heading.test(line) || fence.test(line) || rule.test(line) || quote.test(line) || listItem.test(line) || tableAlignment(line, next);
}

function blocks(lines: string[], renderText: RenderText, depth = 0): ReactNode {
  if (depth >= 32) return <p>{renderText(lines.join("\n"))}</p>;
  const nodes: ReactNode[] = [];
  let index = 0;
  while (index < lines.length) {
    const start = index;
    const line = lines[index++];
    if (!line.trim()) continue;
    const code = line.match(fence);
    const title = line.match(heading);
    const list = line.match(listItem);
    const align = tableAlignment(line, lines[index]);
    if (code) {
      const first = index;
      const closing = new RegExp("^ {0,3}`{" + code[1].length + ",} *$");
      while (index < lines.length && !closing.test(lines[index])) index++;
      nodes.push(<CodeBlock key={start} language={code[2].trim().split(/\s+/)[0]} code={lines.slice(first, index).join("\n")} />);
      if (index < lines.length) index++;
    } else if (title) {
      nodes.push(createElement("h" + title[1].length, { key: start }, inline(title[2].replace(/\s+#+\s*$/, ""), renderText)));
    } else if (rule.test(line)) {
      nodes.push(<hr key={start} />);
    } else if (quote.test(line)) {
      while (index < lines.length && quote.test(lines[index])) index++;
      const quoted = lines.slice(start, index).map(value => value.replace(quote, ""));
      nodes.push(<blockquote key={start}>{blocks(quoted, renderText, depth + 1)}</blockquote>);
    } else if (align) {
      const first = ++index;
      while (index < lines.length && lines[index].includes("|") && !startsBlock(lines[index], undefined)) index++;
      nodes.push(<Table key={start} header={line} rows={lines.slice(first, index)} align={align} renderText={renderText} />);
    } else if (list) {
      const listType = list[2].at(-1);
      const items: ReactNode[] = [];
      let item: RegExpMatchArray | null = list;
      while (item) {
        const contentIndent = item[0].length - item[4].length;
        const body = [item[4]];
        while (index < lines.length) {
          const continuation = lines[index];
          if (continuation.trim() && !continuation.startsWith(" ".repeat(contentIndent))) break;
          body.push(continuation.slice(contentIndent));
          index++;
        }
        items.push(<li key={items.length}>{blocks(body, renderText, depth + 1)}</li>);
        item = lines[index]?.match(listItem) ?? null;
        if (!item || item[2].at(-1) !== listType || item[1] !== list[1] || rule.test(lines[index])) break;
        index++;
      }
      nodes.push(listType === "." ? <ol key={start} start={Number.parseInt(list[2], 10)}>{items}</ol> : <ul key={start}>{items}</ul>);
    } else {
      while (index < lines.length && !startsBlock(lines[index], lines[index + 1])) index++;
      nodes.push(<p key={start}>{inline(lines.slice(start, index).join("\n"), renderText)}</p>);
    }
  }
  return nodes;
}

export function Markdown({ text, panes = [], onOpenPane }: { text: string; panes?: Pane[]; onOpenPane?: (pane: Pane) => void }) {
  return <div className="markdown-content">{blocks(text.replace(/\r\n?/g, "\n").split("\n"), paneMentions(panes, onOpenPane))}</div>;
}
