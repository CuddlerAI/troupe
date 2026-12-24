import legacyAssert from "node:assert";
import assert from "node:assert/strict";
import { inspect, isDeepStrictEqual } from "node:util";
import { act } from "react";
import type * as HappyDom from "happy-dom" with { "resolution-mode": "import" };

const { Element, Node, Window }: typeof HappyDom = require("happy-dom");

function truncate(value: string, limit = 60) {
  const collapsed = value.replace(/\s+/g, " ").trim();
  return collapsed.length > limit ? collapsed.slice(0, limit - 3) + "..." : collapsed;
}

function inspectNode(this: HappyDom.Node) {
  if (typeof this.nodeType !== "number") return `[${this.constructor?.name || "Node"} prototype]`;
  if (this instanceof Element && this.nodeType === Node.ELEMENT_NODE) {
    const parts = [this.tagName.toLowerCase()];
    for (const name of ["id", "class", "role", "aria-label"]) {
      const value = this.getAttribute(name);
      if (value) parts.push(`${name}=${JSON.stringify(truncate(value))}`);
    }
    return `<${parts.join(" ")}>`;
  }
  if (this.nodeType === Node.TEXT_NODE) return `#text ${JSON.stringify(truncate(this.nodeValue ?? ""))}`;
  if (this.nodeType === Node.COMMENT_NODE) return `<!-- ${truncate(this.nodeValue ?? "")} -->`;
  if (this.nodeType === Node.DOCUMENT_NODE) return "#document";
  if (this.nodeType === Node.DOCUMENT_TYPE_NODE) return `<!DOCTYPE ${this.nodeName}>`;
  if (this.nodeType === Node.DOCUMENT_FRAGMENT_NODE) return `[${this.constructor?.name || "DocumentFragment"}]`;
  return `[${this.constructor?.name || "Node"}${this.nodeName ? " " + this.nodeName : ""}]`;
}

Object.defineProperty(Node.prototype, inspect.custom, {
  configurable: true,
  value: inspectNode,
  writable: true,
});

class InspectedNode {
  readonly summary: string;

  constructor(node: HappyDom.Node) {
    this.summary = inspect(node);
  }

  [inspect.custom]() {
    return this.summary;
  }
}

function isPlainRecord(value: object): value is Record<PropertyKey, unknown> {
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function containsNode(value: unknown, seen = new WeakSet<object>(), depth = 0): boolean {
  if (typeof value !== "object" || value === null || depth > 16) return false;
  if (value instanceof Node) return true;
  if (seen.has(value)) return false;
  seen.add(value);
  if (Array.isArray(value)) return value.some(item => containsNode(item, seen, depth + 1));
  if (value instanceof Set) {
    for (const item of value) if (containsNode(item, seen, depth + 1)) return true;
    return false;
  }
  if (value instanceof Map) {
    for (const [k, v] of value) {
      if (containsNode(k, seen, depth + 1) || containsNode(v, seen, depth + 1)) return true;
    }
    return false;
  }
  if (isPlainRecord(value)) {
    return Object.values(value).some(item => containsNode(item, seen, depth + 1));
  }
  return false;
}

function sanitizeNodes(value: unknown, seen = new WeakMap<object, unknown>(), depth = 0): unknown {
  if (typeof value !== "object" || value === null || depth > 16) return value;
  if (value instanceof Node) return new InspectedNode(value);
  if (seen.has(value)) return seen.get(value);
  if (Array.isArray(value)) {
    const copy: unknown[] = [];
    seen.set(value, copy);
    for (const item of value) copy.push(sanitizeNodes(item, seen, depth + 1));
    return copy;
  }
  if (value instanceof Set) {
    const copy = new Set<unknown>();
    seen.set(value, copy);
    for (const item of value) copy.add(sanitizeNodes(item, seen, depth + 1));
    return copy;
  }
  if (value instanceof Map) {
    const copy = new Map<unknown, unknown>();
    seen.set(value, copy);
    for (const [k, v] of value) copy.set(sanitizeNodes(k, seen, depth + 1), sanitizeNodes(v, seen, depth + 1));
    return copy;
  }
  if (isPlainRecord(value)) {
    const copy: Record<PropertyKey, unknown> = Object.getPrototypeOf(value) === null ? Object.create(null) : {};
    seen.set(value, copy);
    for (const key of Object.keys(value)) copy[key] = sanitizeNodes(value[key], seen, depth + 1);
    return copy;
  }
  return value;
}

type StackStart = NonNullable<ConstructorParameters<typeof assert.AssertionError>[0]>["stackStartFn"];

function failWithNodeSummary(
  actual: unknown,
  expected: unknown,
  operator: string,
  message: string | Error | undefined,
  stackStartFn: StackStart,
): never {
  if (message instanceof Error) throw message;
  const same = Object.is(actual, expected);
  const safeActual = sanitizeNodes(actual);
  throw new assert.AssertionError({
    actual: safeActual,
    expected: same ? safeActual : sanitizeNodes(expected),
    message,
    operator,
    stackStartFn,
  });
}

function defineAssertMethod(target: object, name: string, value: unknown) {
  Object.defineProperty(target, name, {
    configurable: true,
    enumerable: true,
    value,
    writable: true,
  });
}

type AssertCompare = (actual: unknown, expected: unknown, message?: string | Error) => void;

function wrapAssertTarget(target: typeof assert | typeof legacyAssert, loose: boolean) {
  const origStrictEqual: AssertCompare = target.strictEqual;
  const origNotStrictEqual: AssertCompare = target.notStrictEqual;
  const origDeepStrictEqual: AssertCompare = target.deepStrictEqual;
  const origNotDeepStrictEqual: AssertCompare = target.notDeepStrictEqual;

  function safeStrictEqual(actual: unknown, expected: unknown, message?: string | Error) {
    if (Object.is(actual, expected)) return;
    if (actual instanceof Node || expected instanceof Node) {
      failWithNodeSummary(actual, expected, "strictEqual", message, safeStrictEqual);
    }
    origStrictEqual(actual, expected, message);
  }

  function safeNotStrictEqual(actual: unknown, expected: unknown, message?: string | Error) {
    if (!Object.is(actual, expected)) return;
    if (actual instanceof Node) {
      failWithNodeSummary(actual, expected, "notStrictEqual", message, safeNotStrictEqual);
    }
    origNotStrictEqual(actual, expected, message);
  }

  function safeDeepStrictEqual(actual: unknown, expected: unknown, message?: string | Error) {
    if (isDeepStrictEqual(actual, expected)) return;
    if (containsNode(actual) || containsNode(expected)) {
      failWithNodeSummary(actual, expected, "deepStrictEqual", message, safeDeepStrictEqual);
    }
    origDeepStrictEqual(actual, expected, message);
  }

  function safeNotDeepStrictEqual(actual: unknown, expected: unknown, message?: string | Error) {
    if (!isDeepStrictEqual(actual, expected)) return;
    if (containsNode(actual)) {
      failWithNodeSummary(actual, expected, "notDeepStrictEqual", message, safeNotDeepStrictEqual);
    }
    origNotDeepStrictEqual(actual, expected, message);
  }

  defineAssertMethod(target, "strictEqual", safeStrictEqual);
  defineAssertMethod(target, "notStrictEqual", safeNotStrictEqual);
  defineAssertMethod(target, "deepStrictEqual", safeDeepStrictEqual);
  defineAssertMethod(target, "notDeepStrictEqual", safeNotDeepStrictEqual);
  if (loose) {
    const origEqual = target.equal;
    const origNotEqual = target.notEqual;
    function safeLooseEqual(actual: unknown, expected: unknown, message?: string | Error) {
      if (actual == expected) return;
      if (actual instanceof Node || expected instanceof Node) {
        failWithNodeSummary(actual, expected, "==", message, safeLooseEqual);
      }
      origEqual(actual, expected, message);
    }
    function safeNotLooseEqual(actual: unknown, expected: unknown, message?: string | Error) {
      if (actual != expected) return;
      if (actual instanceof Node || expected instanceof Node) {
        failWithNodeSummary(actual, expected, "!=", message, safeNotLooseEqual);
      }
      origNotEqual(actual, expected, message);
    }
    defineAssertMethod(target, "equal", safeLooseEqual);
    defineAssertMethod(target, "notEqual", safeNotLooseEqual);
  } else {
    defineAssertMethod(target, "equal", safeStrictEqual);
    defineAssertMethod(target, "notEqual", safeNotStrictEqual);
    defineAssertMethod(target, "deepEqual", safeDeepStrictEqual);
    defineAssertMethod(target, "notDeepEqual", safeNotDeepStrictEqual);
  }
}

wrapAssertTarget(assert, false);
wrapAssertTarget(legacyAssert, true);

export const page = new Window({ url: "http://localhost/" });
Object.assign(globalThis, { window: page, document: page.document, IS_REACT_ACT_ENVIRONMENT: true });

export function button(root: Element, name: string) {
  const buttons = [...root.querySelectorAll("button")].filter(item => (item.getAttribute("aria-label") ?? item.textContent?.trim()) === name);
  assert.equal(buttons.length, 1, `Expected one "${name}" button`);
  return buttons[0];
}

export async function click(element: HTMLElement) {
  await act(async () => element.click());
}

export async function fill(element: Element, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new window.Event(element.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  });
}
