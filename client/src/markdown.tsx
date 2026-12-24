import { createElement, Fragment, useContext, useMemo, useState, useSyncExternalStore, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { externalLink } from "./external-link";
import { formatLineBadge, parseFileLink, type ParsedFileLink } from "./file-link";
import type { Pane } from "./generated/contract";
import { Icon } from "./icons";
import { MarkdownLink, MarkdownLinks } from "./markdown-link";
import { ModalDialog } from "./modal-dialog";

type RenderText = (text: string, precededByAt?: boolean, beforeOpen?: () => void) => ReactNode;
const plainText: RenderText = text => text;
const trailingAt = /[@\uFF20]$/;
const leadingAt = /^[@\uFF20]/;
const leadToken = /^(\s*(?:[A-Za-z0-9._-]{1,6}|[^\s]{1,2}))([\s\S]*)$/u;

function hasSelectionWithin(element: HTMLElement): boolean {
  const selection = element.ownerDocument?.getSelection?.();
  if (!selection || selection.isCollapsed || !selection.toString().trim()) return false;
  return (selection.anchorNode !== null && element.contains(selection.anchorNode))
    || (selection.focusNode !== null && element.contains(selection.focusNode));
}

function handleInlineButtonKeyDown(event: KeyboardEvent<HTMLElement>, activate: () => void) {
  if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
  if (event.key !== "Enter" && event.key !== " ") return;
  event.preventDefault();
  if (event.repeat) return;
  activate();
}

export function InlineMention({ label, prefix, hasAt = false, onOpen }: {
  label: string;
  prefix?: string;
  hasAt?: boolean;
  onOpen: () => void;
}) {
  const splitLeading = !prefix && leadingAt.test(label);
  const shownPrefix = prefix ?? (splitLeading ? label[0] : undefined);
  const shownLabel = splitLeading ? label.slice(1) : label;
  const explicitAt = Boolean(shownPrefix) || hasAt;
  return <span
    role="button"
    tabIndex={0}
    className="inline-mention"
    data-has-at={explicitAt ? "true" : undefined}
    onClick={event => {
      if (!hasSelectionWithin(event.currentTarget)) onOpen();
    }}
    onKeyDown={event => handleInlineButtonKeyDown(event, onOpen)}
  >{shownPrefix && <span className="inline-mention-prefix">{shownPrefix}</span>}{shownLabel}</span>;
}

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
  return (text, precededByAt = false, beforeOpen) => {
    const parts = text.split(pattern);
    const absorbed: (string | undefined)[] = Array(parts.length);
    for (let i = 1; i < parts.length; i += 2) {
      const previous = parts[i - 1];
      if (previous && trailingAt.test(previous) && !leadingAt.test(parts[i])) {
        absorbed[i] = previous.slice(-1);
        parts[i - 1] = previous.slice(0, -1);
      }
    }
    return parts.map((part, index) => {
      if (index % 2 === 0) return part;
      const prefix = absorbed[index];
      const hasAt = Boolean(prefix) || (index === 1 && !parts[0] && precededByAt);
      return <InlineMention key={index} prefix={prefix} label={part} hasAt={hasAt} onOpen={() => {
        beforeOpen?.();
        open(names.get(part)!);
      }} />;
    });
  };
}

type InlineNode = string | { tag: "code"; text: string } | { tag: "br" }
  | { tag: "file"; link: ParsedFileLink; children: InlineNode[] }
  | { tag: "a"; href: string; children: InlineNode[]; autolinkRaw?: string }
  | { tag: "strong" | "em" | "del"; children: InlineNode[] };

type InlineFrame = { marker: string; children: InlineNode[] };

function hasExplicitLink(node: InlineNode): boolean {
  if (typeof node === "string") return false;
  if (node.tag === "file") return true;
  if (node.tag === "a") return node.autolinkRaw === undefined;
  return "children" in node && node.children.some(hasExplicitLink);
}

function flattenAutoLinks(nodes: InlineNode[]): InlineNode[] {
  return nodes.map(node => {
    if (typeof node === "string" || node.tag === "code" || node.tag === "br") return node;
    if (node.tag === "a" && node.autolinkRaw !== undefined) return node.autolinkRaw;
    return { ...node, children: flattenAutoLinks(node.children) };
  });
}

function inlinePlainText(nodes: InlineNode[]): string {
  return nodes.map(node => {
    if (typeof node === "string") return node;
    if (node.tag === "code") return node.text;
    if (node.tag === "br") return " ";
    return inlinePlainText(node.children);
  }).join("");
}

function labelContainsLine(label: string, startLine: number, endLine?: number): boolean {
  const pattern = endLine !== undefined && endLine > startLine
    ? new RegExp(`(?::|#L?)${startLine}-L?${endLine}(?!\\d)`)
    : new RegExp(`(?::|#L?)${startLine}(?!\\d)`);
  return pattern.test(label);
}

const inlineToken = /\\([\\`*_[\]~|])|(?<!`)(`+)(?!`)([\s\S]*?)(?<!`)\2(?!`)|(<(?:https?:\/\/|mailto:))|(https?:\/\/)|\[(?!\])|\](?:\(((?:[^()\s]|\([^()\s]*\))*)\))?|\*+|__|~~|( {2,}|\\)\n|\n/gi;
const bareUrlStop = /[\s<>"`\\\u0000-\u001f\u007f\u00ab\u00b7\u00bb\u2013\u2014\u2018-\u201f\u2026\u2039\u203a\u3000-\u303f\ufe30-\ufe6f\uff00-\uffef\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;
const bareUrlTrailingPunct = /[.,;:!?'"]/;

function scanAngleAutolink(text: string, start: number, prefixLength: number): { end: number; node: InlineNode | null } | null {
  let i = start + prefixLength;
  while (i < text.length) {
    const ch = text[i];
    if (ch === ">") {
      if (i === start + prefixLength) return null;
      const inner = text.slice(start + 1, i);
      const href = externalLink(inner);
      return {
        end: i + 1,
        node: href ? { tag: "a", href, children: [inner], autolinkRaw: text.slice(start, i + 1) } : null,
      };
    }
    if (ch === "<" || /\s/.test(ch)) return null;
    i++;
  }
  return null;
}

function canStartBareUrl(text: string, start: number, stack: InlineFrame[], lastClosedUnderscoreEnd: number): boolean {
  if (start === 0) return true;
  const before = text[start - 1];
  if (before === "<") return false;
  if (before === "_") {
    if (start === lastClosedUnderscoreEnd) return true;
    const frame = stack[stack.length - 1];
    return frame.marker === "__" && frame.children.length === 0;
  }
  return !/[A-Za-z0-9]/.test(before);
}

function consumeClosingStars(frames: number[], runLength: number): number {
  let remaining = runLength;
  let consumed = 0;
  while (remaining > 0) {
    let idx = -1;
    for (let i = frames.length - 1; i >= 0; i--) {
      const len = frames[i];
      if ((len >= 2 && remaining >= 2) || (len % 2 === 1 && remaining % 2 === 1)) {
        idx = i;
        break;
      }
    }
    if (idx < 0) break;
    const width = Math.min(2, frames[idx], remaining);
    frames[idx] -= width;
    if (frames[idx] === 0) frames.splice(idx, 1);
    remaining -= width;
    consumed += width;
  }
  return consumed;
}

function closesTailBeforeBracket(
  text: string,
  pos: number,
  stars: number[],
  underscores: number,
  tildes: number,
): boolean {
  let i = pos;
  while (i < text.length) {
    const ch = text[i];
    if (ch === "*" && stars.length > 0) {
      let runEnd = i + 1;
      while (runEnd < text.length && text[runEnd] === "*") runEnd++;
      const runLen = runEnd - i;
      if (consumeClosingStars(stars, runLen) === runLen) {
        i = runEnd;
        continue;
      }
      return false;
    }
    if (ch === "_" && underscores > 0 && text[i + 1] === "_") {
      underscores--;
      i += 2;
      continue;
    }
    if (ch === "~" && tildes > 0 && text[i + 1] === "~") {
      tildes--;
      i += 2;
      continue;
    }
    break;
  }
  while (i < text.length && bareUrlTrailingPunct.test(text[i])) i++;
  const next = text[i];
  return next === "(" || next === "[" || next === "{";
}

function findEmphasisBreakBeforeBracket(
  text: string,
  pos: number,
  openStarFrames: readonly number[],
  openUnderscores: number,
  openTildes: number,
): { stopAt: number; advanceTo: number } | null {
  const ch = text[pos];
  if (ch === "*" && openStarFrames.length > 0) {
    let runEnd = pos + 1;
    while (runEnd < text.length && text[runEnd] === "*") runEnd++;
    const stars = openStarFrames.slice();
    const consumed = consumeClosingStars(stars, runEnd - pos);
    if (consumed > 0 && closesTailBeforeBracket(text, runEnd, stars, openUnderscores, openTildes)) {
      return { stopAt: runEnd - consumed, advanceTo: runEnd };
    }
    return { stopAt: -1, advanceTo: runEnd };
  }
  if (ch === "_" && openUnderscores > 0 && text[pos + 1] === "_") {
    let runEnd = pos + 2;
    while (runEnd < text.length && text[runEnd] === "_") runEnd++;
    const pairs = Math.min(openUnderscores, Math.floor((runEnd - pos) / 2));
    if (closesTailBeforeBracket(text, runEnd, openStarFrames.slice(), openUnderscores - pairs, openTildes)) {
      return { stopAt: runEnd - pairs * 2, advanceTo: runEnd };
    }
    return { stopAt: -1, advanceTo: runEnd };
  }
  if (ch === "~" && openTildes > 0 && text[pos + 1] === "~") {
    let runEnd = pos + 2;
    while (runEnd < text.length && text[runEnd] === "~") runEnd++;
    const pairs = Math.min(openTildes, Math.floor((runEnd - pos) / 2));
    if (closesTailBeforeBracket(text, runEnd, openStarFrames.slice(), openUnderscores, openTildes - pairs)) {
      return { stopAt: runEnd - pairs * 2, advanceTo: runEnd };
    }
    return { stopAt: -1, advanceTo: runEnd };
  }
  return null;
}

function scanBareUrl(text: string, start: number, schemeLength: number, stack: InlineFrame[]): { scanEnd: number; end: number; node: InlineNode | null } {
  const openStarFrames: number[] = [];
  let openUnderscores = 0;
  let openTildes = 0;
  for (let j = stack.length - 1; j > 0; j--) {
    const marker = stack[j].marker;
    if (marker === "[") break;
    if (marker[0] === "*") openStarFrames.unshift(marker.length);
    else if (marker === "__") openUnderscores++;
    else if (marker === "~~") openTildes++;
  }
  let i = start + schemeLength;
  let parens = 0;
  let brackets = 0;
  let braces = 0;
  let stoppedAtEmphasis = false;
  while (i < text.length) {
    const codePoint = text.codePointAt(i)!;
    const ch = String.fromCodePoint(codePoint);
    if (bareUrlStop.test(ch)) break;
    if (parens === 0 && brackets === 0 && braces === 0 && (ch === "*" || ch === "_" || ch === "~")) {
      const emphasisBreak = findEmphasisBreakBeforeBracket(text, i, openStarFrames, openUnderscores, openTildes);
      if (emphasisBreak) {
        if (emphasisBreak.stopAt >= 0) {
          i = emphasisBreak.stopAt;
          stoppedAtEmphasis = true;
          break;
        }
        i = emphasisBreak.advanceTo;
        continue;
      }
    }
    if (ch === "(") parens++;
    else if (ch === ")") {
      if (parens === 0) break;
      parens--;
    } else if (ch === "[") brackets++;
    else if (ch === "]") {
      if (brackets === 0) break;
      brackets--;
    } else if (ch === "{") braces++;
    else if (ch === "}") {
      if (braces === 0) break;
      braces--;
    }
    i += ch.length;
  }
  const scanEnd = i;
  let end = scanEnd;
  while (end > start + schemeLength) {
    const last = text[end - 1];
    if (bareUrlTrailingPunct.test(last)) {
      end--;
      continue;
    }
    if (last === "(" && parens > 0) {
      parens--;
      end--;
      continue;
    }
    if (last === "[" && brackets > 0) {
      brackets--;
      end--;
      continue;
    }
    if (last === "{" && braces > 0) {
      braces--;
      end--;
      continue;
    }
    if (!stoppedAtEmphasis && last === "*" && openStarFrames.length > 0) {
      let runStart = end - 1;
      while (runStart > start + schemeLength && text[runStart - 1] === "*") runStart--;
      const consumed = consumeClosingStars(openStarFrames, end - runStart);
      if (consumed > 0) {
        end -= consumed;
        continue;
      }
    }
    if (!stoppedAtEmphasis && last === "_" && openUnderscores > 0 && end - start - schemeLength >= 2 && text[end - 2] === "_") {
      openUnderscores--;
      end -= 2;
      continue;
    }
    if (!stoppedAtEmphasis && last === "~" && openTildes > 0 && end - start - schemeLength >= 2 && text[end - 2] === "~") {
      openTildes--;
      end -= 2;
      continue;
    }
    break;
  }
  if (end <= start + schemeLength) return { scanEnd, end: start + schemeLength, node: null };
  const url = text.slice(start, end);
  const href = externalLink(url);
  return {
    scanEnd,
    end,
    node: href ? { tag: "a", href, children: [url], autolinkRaw: url } : null,
  };
}

function inlineNodes(text: string, allowFileLinks: boolean) {
  const root: InlineNode[] = [];
  const stack: InlineFrame[] = [{ marker: "", children: root }];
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
  const pattern = new RegExp(inlineToken.source, inlineToken.flags);
  let cursor = 0;
  let failedBareEnd = -1;
  let lastClosedUnderscoreEnd = -1;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(text)) !== null) {
    const [token, escaped, ticks, code, anglePrefix, bareScheme, url, hardBreak] = match;
    const start = match.index;
    if (start > cursor) top().children.push(text.slice(cursor, start));
    cursor = start + token.length;
    if (escaped) top().children.push(escaped);
    else if (ticks) top().children.push({ tag: "code", text: code.replace(/\n/g, " ") });
    else if (anglePrefix) {
      const scanned = scanAngleAutolink(text, start, anglePrefix.length);
      if (scanned) {
        top().children.push(scanned.node ?? text.slice(start, scanned.end));
        cursor = scanned.end;
        pattern.lastIndex = cursor;
      } else {
        top().children.push(anglePrefix);
      }
    } else if (bareScheme) {
      if (start < failedBareEnd || !canStartBareUrl(text, start, stack, lastClosedUnderscoreEnd)) {
        top().children.push(bareScheme);
        continue;
      }
      const scanned = scanBareUrl(text, start, bareScheme.length, stack);
      if (scanned.node) {
        top().children.push(scanned.node);
        cursor = scanned.end;
        pattern.lastIndex = cursor;
      } else {
        failedBareEnd = Math.max(failedBareEnd, scanned.scanEnd);
        top().children.push(bareScheme);
      }
    } else if (token.endsWith("\n")) top().children.push(hardBreak ? { tag: "br" } : " ");
    else if (token === "[") open(token);
    else if (token.startsWith("]")) {
      if (!stack.some(frame => frame.marker === "[")) {
        top().children.push(token);
        continue;
      }
      while (top().marker !== "[") unwrap();
      const href = externalLink(url);
      const fileLink = !href && allowFileLinks ? parseFileLink(url) : null;
      if ((href || fileLink) && !top().children.some(hasExplicitLink)) {
        const label = flattenAutoLinks(stack.pop()!.children);
        top().children.push(href
          ? { tag: "a", href, children: label }
          : { tag: "file", link: fileLink!, children: label });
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
        if (token === "__") lastClosedUnderscoreEnd = cursor;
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

function splitLeadText(text: string): { lead: string; rest: string; found: boolean } {
  const match = text.match(leadToken);
  if (!match) return { lead: text, rest: "", found: false };
  return { lead: match[1], rest: match[2], found: true };
}

function splitLeadNode(node: InlineNode): { lead?: InlineNode; rest?: InlineNode; found: boolean } {
  if (typeof node === "string") {
    const split = splitLeadText(node);
    return { lead: split.lead || undefined, rest: split.rest || undefined, found: split.found };
  }
  if (node.tag === "code") {
    const split = splitLeadText(node.text);
    return {
      lead: split.lead ? { tag: "code", text: split.lead } : undefined,
      rest: split.rest ? { tag: "code", text: split.rest } : undefined,
      found: split.found,
    };
  }
  if (node.tag === "br") return { lead: node, found: false };
  const split = splitLeadNodes(node.children);
  return {
    lead: split.lead.length ? { ...node, children: split.lead } : undefined,
    rest: split.rest.length ? { ...node, children: split.rest } : undefined,
    found: split.found,
  };
}

function splitLeadNodes(nodes: InlineNode[]): { lead: InlineNode[]; rest: InlineNode[]; found: boolean } {
  const lead: InlineNode[] = [];
  for (let i = 0; i < nodes.length; i++) {
    const split = splitLeadNode(nodes[i]);
    if (split.lead) lead.push(split.lead);
    if (split.found) {
      const rest: InlineNode[] = [];
      if (split.rest) rest.push(split.rest);
      rest.push(...nodes.slice(i + 1));
      return { lead, rest, found: true };
    }
  }
  return { lead, rest: [], found: false };
}

function fileVisibleLineBadge(link: ParsedFileLink, children: InlineNode[]): string | null {
  const badge = formatLineBadge(link.startLine, link.endLine);
  if (badge === null || link.startLine === undefined) return null;
  return labelContainsLine(inlinePlainText(children), link.startLine, link.endLine) ? null : badge;
}

function nodeTrailingAt(node: InlineNode): boolean | null {
  if (typeof node === "string") return node.length ? trailingAt.test(node) : null;
  if (node.tag === "code") return node.text.length ? trailingAt.test(node.text) : null;
  if (node.tag === "br") return false;
  if (node.tag === "file" && fileVisibleLineBadge(node.link, node.children)) return false;
  for (let i = node.children.length - 1; i >= 0; i--) {
    const state = nodeTrailingAt(node.children[i]);
    if (state !== null) return state;
  }
  return null;
}

function renderInline(nodes: InlineNode[], renderText: RenderText, onOpenFileLink?: (link: ParsedFileLink) => void, precededByAt = false): ReactNode {
  let atPrefix = precededByAt;
  return nodes.map((node, index) => {
    const leadingAtPrefix = atPrefix;
    const trailing = nodeTrailingAt(node);
    if (trailing !== null) atPrefix = trailing;
    if (typeof node === "string") return <Fragment key={index}>{renderText(node, leadingAtPrefix)}</Fragment>;
    if (node.tag === "code") return <code key={index}>{node.text}</code>;
    if (node.tag === "br") return <br key={index} />;
    if (node.tag === "a") return <MarkdownLink key={index + ":" + node.href} href={node.href}>
      {renderInline(node.children, plainText, onOpenFileLink)}</MarkdownLink>;
    if (node.tag === "file") {
      const { link } = node;
      const badge = formatLineBadge(link.startLine, link.endLine);
      const visibleBadge = fileVisibleLineBadge(link, node.children);
      const tooltip = `${link.target}${badge ?? ""}`;
      const { lead, rest, found } = splitLeadNodes(node.children);
      const leadBadge = !found && visibleBadge !== null;
      const open = () => onOpenFileLink?.(link);
      return <span
        key={index}
        role="button"
        tabIndex={0}
        className="markdown-file-link"
        data-file-kind={link.kindHint}
        title={tooltip}
        onClick={event => {
          if (!hasSelectionWithin(event.currentTarget)) open();
        }}
        onKeyDown={event => handleInlineButtonKeyDown(event, open)}
      >
        <span className="markdown-file-link-lead">
          <Icon name={link.kindHint} size={14} className="markdown-file-link-icon" />
          {lead.length > 0 && <span className="markdown-file-link-text">{renderInline(lead, plainText, undefined)}</span>}
          {leadBadge && <span className="markdown-file-link-lines">{visibleBadge}</span>}
        </span>
        {rest.length > 0 && <span className="markdown-file-link-text">{renderInline(rest, plainText, undefined)}</span>}
        {visibleBadge !== null && !leadBadge && <span className="markdown-file-link-lines">{visibleBadge}</span>}
      </span>;
    }
    return createElement(node.tag, { key: index }, renderInline(node.children, renderText, onOpenFileLink, leadingAtPrefix));
  });
}

function inline(text: string, renderText: RenderText, onOpenFileLink?: (link: ParsedFileLink) => void): ReactNode {
  return renderInline(inlineNodes(text, Boolean(onOpenFileLink)), renderText, onOpenFileLink);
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

const WIDE_COLUMN_WIDTH = 18;
const TABLE_COPY_RESET_MS = 1600;
type TableCopyStatus = "" | "copied" | "failed";

function displayWidth(text: string): number {
  let width = 0;
  for (const char of text) {
    width += char.codePointAt(0)! <= 0x7f ? 1 : 2;
  }
  return width;
}

function formatTableCell(value: string): string {
  return value.replace(/\|/g, "\\|");
}

function formatTableMarkdown(headerCells: string[], bodyRows: string[][], align: Alignment[]): string {
  const formatRow = (values: string[]) => `| ${align.map((_, index) => formatTableCell(values[index] ?? "")).join(" | ")} |`;
  const delimiter = `| ${align.map(column => (
    column === "left" ? ":---" : column === "center" ? ":---:" : column === "right" ? "---:" : "---"
  )).join(" | ")} |`;
  return [formatRow(headerCells), delimiter, ...bodyRows.map(formatRow)].join("\n");
}

class TableCopyStore {
  private status: TableCopyStatus = "";
  private listeners = new Set<() => void>();
  private generation = 0;
  private timer?: ReturnType<typeof setTimeout>;

  constructor(private readonly markdown: string) {}

  getSnapshot = () => this.status;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
      if (this.listeners.size === 0) {
        this.generation += 1;
        clearTimeout(this.timer);
        this.status = "";
      }
    };
  };

  async copy() {
    const attempt = ++this.generation;
    clearTimeout(this.timer);
    let next: TableCopyStatus = "copied";
    try {
      await navigator.clipboard.writeText(this.markdown);
    } catch {
      next = "failed";
    }
    if (this.listeners.size === 0 || attempt !== this.generation) return;
    this.emit(next);
    this.timer = setTimeout(() => {
      if (this.listeners.size > 0 && attempt === this.generation) this.emit("");
    }, TABLE_COPY_RESET_MS);
  }

  private emit(next: TableCopyStatus) {
    if (this.status === next) return;
    this.status = next;
    for (const listener of this.listeners) listener();
  }
}

function Table({ header, rows, align, renderText, onOpenFileLink }: {
  header: string; rows: string[]; align: Alignment[]; renderText: RenderText; onOpenFileLink?: (link: ParsedFileLink) => void;
}) {
  const allowFileLinks = Boolean(onOpenFileLink);
  const headerValues = cells(header);
  const bodyValues = rows.map(cells);
  const headerAst = align.map((_, index) => inlineNodes(headerValues[index] ?? "", allowFileLinks));
  const bodyAst = bodyValues.map(values => align.map((_, index) => inlineNodes(values[index] ?? "", allowFileLinks)));
  const wideColumns = align.map((_, index) => {
    let maxWidth = displayWidth(inlinePlainText(headerAst[index]));
    for (const row of bodyAst) {
      const width = displayWidth(inlinePlainText(row[index]));
      if (width > maxWidth) maxWidth = width;
    }
    return maxWidth >= WIDE_COLUMN_WIDTH;
  });
  const tableMarkdown = formatTableMarkdown(headerValues, bodyValues, align);
  const copyStore = useMemo(() => new TableCopyStore(tableMarkdown), [tableMarkdown]);
  const [expanded, setExpanded] = useState(false);
  const links = useContext(MarkdownLinks);
  const copyStatus = useSyncExternalStore(copyStore.subscribe, copyStore.getSnapshot, copyStore.getSnapshot);
  const copyTitle = copyStatus === "copied" ? "Copied" : copyStatus === "failed" ? "Copy failed" : "Copy table";
  const copyStatusText = copyStatus === "copied" ? "Copied" : copyStatus === "failed" ? "Copy failed" : "";
  const tableSummary = `${rows.length} ${rows.length === 1 ? "row" : "rows"} \u00b7 ${align.length} ${align.length === 1 ? "col" : "cols"}`;
  const renderTableGrid = (cellRenderText: RenderText, cellOpenFileLink?: (link: ParsedFileLink) => void) => (
    <table>
      <thead>
        <tr>
          {align.map((textAlign, index) => (
            <th key={index} className={wideColumns[index] ? "markdown-table-wide-col" : undefined} style={{ textAlign }}>
              {renderInline(headerAst[index], cellRenderText, cellOpenFileLink)}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {bodyAst.map((row, rowIndex) => (
          <tr key={rowIndex}>
            {align.map((textAlign, colIndex) => (
              <td key={colIndex} style={{ textAlign }}>
                {renderInline(row[colIndex], cellRenderText, cellOpenFileLink)}
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
  const modalRenderText: RenderText = (text, precededByAt) => renderText(text, precededByAt, () => setExpanded(false));
  const modalOpenFileLink = onOpenFileLink
    ? (link: ParsedFileLink) => {
        setExpanded(false);
        onOpenFileLink(link);
      }
    : undefined;
  return <div className="markdown-table-block">
    <div className="markdown-table-copy-zone" data-status={copyStatus || undefined}>
      <span className="markdown-table-copy-status" role="status" data-status={copyStatus || undefined}>
        {copyStatusText}
      </span>
      <div className="markdown-table-actions">
        <button
          type="button"
          className="btn btn-xs btn-ghost markdown-table-copy"
          aria-label="Copy table"
          title={copyTitle}
          data-status={copyStatus || undefined}
          onClick={() => void copyStore.copy()}
        >
          <Icon name={copyStatus === "copied" ? "check" : "copy"} size={14} />
        </button>
        <button
          type="button"
          className="btn btn-xs btn-ghost markdown-table-expand"
          aria-label="Expand table"
          title="Expand table"
          onClick={() => setExpanded(true)}
        >
          <Icon name="expand" size={14} />
        </button>
      </div>
    </div>
    <div className="markdown-table-wrap">
      <div className="markdown-table-scroll">
        {renderTableGrid(renderText, onOpenFileLink)}
      </div>
    </div>
    {expanded && createPortal(
      <ModalDialog
        className="markdown-table-dialog"
        aria-label="Expanded table"
        dismissOnBackdrop
        initialFocus=".markdown-table-dialog-close"
        onDismiss={() => setExpanded(false)}
      >
        <header className="modal-head">
          <div className="markdown-table-dialog-title">
            <strong>Table</strong>
            <span>{tableSummary}</span>
          </div>
          <div className="markdown-table-dialog-actions">
            <span className="markdown-table-dialog-status" role="status" data-status={copyStatus || undefined}>
              {copyStatusText}
            </span>
            <button
              type="button"
              className="btn btn-xs btn-secondary markdown-table-dialog-copy"
              aria-label="Copy table"
              data-status={copyStatus || undefined}
              onClick={() => void copyStore.copy()}
            >
              <Icon name={copyStatus === "copied" ? "check" : "copy"} size={14} />
              <span>Copy</span>
            </button>
            <button
              type="button"
              className="btn btn-xs btn-ghost modal-close markdown-table-dialog-close"
              aria-label="Close table"
              onClick={() => setExpanded(false)}
            >
              <Icon name="close" size={16} />
            </button>
          </div>
        </header>
        <div className="modal-body markdown-table-dialog-body">
          <div className="markdown-content">
            <div className="markdown-table-wrap">
              <div className="markdown-table-scroll">
                <MarkdownLinks.Provider value={links && { ...links, onSelectSplit(target) {
                  setExpanded(false);
                  links.onSelectSplit(target);
                } }}>
                  {renderTableGrid(modalRenderText, modalOpenFileLink)}
                </MarkdownLinks.Provider>
              </div>
            </div>
          </div>
        </div>
      </ModalDialog>,
      document.body,
    )}
  </div>;
}

function startsBlock(line: string, next: string | undefined) {
  return !line.trim() || heading.test(line) || fence.test(line) || rule.test(line) || quote.test(line) || listItem.test(line) || tableAlignment(line, next);
}

function blocks(lines: string[], renderText: RenderText, onOpenFileLink?: (link: ParsedFileLink) => void, depth = 0): ReactNode {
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
      nodes.push(createElement("h" + title[1].length, { key: start }, inline(title[2].replace(/\s+#+\s*$/, ""), renderText, onOpenFileLink)));
    } else if (rule.test(line)) {
      nodes.push(<hr key={start} />);
    } else if (quote.test(line)) {
      while (index < lines.length && quote.test(lines[index])) index++;
      const quoted = lines.slice(start, index).map(value => value.replace(quote, ""));
      nodes.push(<blockquote key={start}>{blocks(quoted, renderText, onOpenFileLink, depth + 1)}</blockquote>);
    } else if (align) {
      const first = ++index;
      while (index < lines.length && lines[index].includes("|") && !startsBlock(lines[index], undefined)) index++;
      nodes.push(<Table key={start} header={line} rows={lines.slice(first, index)} align={align} renderText={renderText} onOpenFileLink={onOpenFileLink} />);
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
        items.push(<li key={items.length}>{blocks(body, renderText, onOpenFileLink, depth + 1)}</li>);
        item = lines[index]?.match(listItem) ?? null;
        if (!item || item[2].at(-1) !== listType || item[1] !== list[1] || rule.test(lines[index])) break;
        index++;
      }
      nodes.push(listType === "." ? <ol key={start} start={Number.parseInt(list[2], 10)}>{items}</ol> : <ul key={start}>{items}</ul>);
    } else {
      while (index < lines.length && !startsBlock(lines[index], lines[index + 1])) index++;
      nodes.push(<p key={start}>{inline(lines.slice(start, index).join("\n"), renderText, onOpenFileLink)}</p>);
    }
  }
  return nodes;
}

export function Markdown({ text, panes = [], onOpenPane, onOpenFileLink }: {
  text: string; panes?: Pane[]; onOpenPane?: (pane: Pane) => void; onOpenFileLink?: (link: ParsedFileLink) => void;
}) {
  return <div className="markdown-content">{blocks(text.replace(/\r\n?/g, "\n").split("\n"), paneMentions(panes, onOpenPane), onOpenFileLink)}</div>;
}
