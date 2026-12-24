import { comparisonBase } from "./repository.mjs";
import { execFileSync, spawnSync } from "node:child_process";
import { lstatSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import ts from "typescript";
import { layoutEffectFix } from "./boundary-rules.mjs";

const effectNames = new Set(["useEffect", "useLayoutEffect"]);
const trackedHookNames = new Set(["useEffect", "useLayoutEffect", "useSyncExternalStore"]);
const fix = "Avoid new async effects or abort controllers in useEffect. Manage requests and cancellation in a Zustand store, event callbacks or useSyncExternalStore.";
const syncStoreFix = "Do not disguise async effects with useSyncExternalStore(..., () => const) or timer calls in subscribe; use an external store with real state or event callbacks.";
const options = { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 };
const git = (...args) => execFileSync("git", args, options);
const paths = (...args) => git(...args, "-z", "--", "client/src").split("\0").filter(Boolean);
const inScope = file => /\.tsx?$/.test(file);

function unwrap(node) {
  while (ts.isParenthesizedExpression(node) || ts.isNonNullExpression(node) || ts.isAsExpression(node) ||
    ts.isTypeAssertionExpression(node) || ts.isSatisfiesExpression(node)) node = node.expression;
  return node;
}

function member(node) {
  if (ts.isPropertyAccessExpression(node)) return node.name;
  if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression)) return node.argumentExpression;
}

function isVoidCallOperand(node) {
  const value = unwrap(node);
  if (ts.isConditionalExpression(value)) return isVoidCallOperand(value.whenTrue) || isVoidCallOperand(value.whenFalse);
  if (ts.isBinaryExpression(value) && [
    ts.SyntaxKind.AmpersandAmpersandToken, ts.SyntaxKind.BarBarToken, ts.SyntaxKind.QuestionQuestionToken,
  ].includes(value.operatorToken.kind)) return isVoidCallOperand(value.left) || isVoidCallOperand(value.right);
  return ts.isCallExpression(value);
}

function isConstantExpr(node) {
  const value = unwrap(node);
  if (ts.isNumericLiteral(value) || ts.isStringLiteral(value) || ts.isNoSubstitutionTemplateLiteral(value) || ts.isBigIntLiteral(value)) return true;
  if (value.kind === ts.SyntaxKind.TrueKeyword || value.kind === ts.SyntaxKind.FalseKeyword || value.kind === ts.SyntaxKind.NullKeyword) return true;
  if (ts.isIdentifier(value) && value.text === "undefined") return true;
  if (ts.isPrefixUnaryExpression(value) && [ts.SyntaxKind.PlusToken, ts.SyntaxKind.MinusToken, ts.SyntaxKind.ExclamationToken].includes(value.operator)) {
    return isConstantExpr(value.operand);
  }
  return false;
}

function isConstantFunction(node) {
  const value = unwrap(node);
  if (!ts.isArrowFunction(value) && !ts.isFunctionExpression(value)) return false;
  if (!ts.isBlock(value.body)) return isConstantExpr(value.body);
  const stmts = value.body.statements;
  if (stmts.length === 0) return true;
  if (stmts.length === 1 && ts.isReturnStatement(stmts[0])) {
    return !stmts[0].expression || isConstantExpr(stmts[0].expression);
  }
  return false;
}

function scan(file, text) {
  const kind = file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, kind);
  const config = { noLib: true, noResolve: true, types: [] };
  const checker = ts.createProgram([file], config, {
    ...ts.createCompilerHost(config),
    getSourceFile: name => name === file ? source : undefined,
  }).getTypeChecker();
  const hits = [];
  function report(id, hook, node) {
    hits.push({ id, hook, line: source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1 });
  }
  function binding(node) {
    if (!ts.isIdentifier(node)) return;
    for (const decl of checker.getSymbolAtLocation(node)?.declarations ?? []) {
      if (ts.isTypeAliasDeclaration(decl) || ts.isInterfaceDeclaration(decl) || ts.isTypeParameterDeclaration(decl) ||
        ts.isTypeOnlyImportDeclaration(decl)) continue;
      const imported = ts.findAncestor(decl, ts.isImportDeclaration);
      if (!imported || !ts.isStringLiteral(imported.moduleSpecifier) || imported.moduleSpecifier.text !== "react") return;
      if (ts.isNamespaceImport(decl) || ts.isImportClause(decl)) return "React";
      if (!ts.isImportSpecifier(decl)) return;
      const name = (decl.propertyName ?? decl.name).text;
      if (name === "default") return "React";
      return trackedHookNames.has(name) || name === "useCallback" ? name : undefined;
    }
    return node.text;
  }
  function globalName(node) {
    const target = unwrap(node);
    const property = member(target);
    if (!property) return binding(target);
    if (["window", "globalThis", "self"].includes(binding(unwrap(target.expression)))) return property.text;
  }
  function hookName(call) {
    const target = unwrap(call.expression);
    const property = member(target);
    const name = property && binding(unwrap(target.expression)) === "React" ? property.text : binding(target);
    return trackedHookNames.has(name) ? name : undefined;
  }
  function resolveCallback(node) {
    const value = unwrap(node);
    if (ts.isArrowFunction(value) || ts.isFunctionExpression(value)) return value;
    if (ts.isCallExpression(value)) {
      const target = unwrap(value.expression);
      const property = member(target);
      const name = property && binding(unwrap(target.expression)) === "React" ? property.text : binding(target);
      if (name === "useCallback" && value.arguments[0]) return resolveCallback(value.arguments[0]);
      return undefined;
    }
    if (!ts.isIdentifier(value)) return undefined;
    for (const decl of checker.getSymbolAtLocation(value)?.declarations ?? []) {
      if (ts.isFunctionDeclaration(decl) && decl.body) return decl;
      if (ts.isVariableDeclaration(decl) && decl.initializer) return resolveCallback(decl.initializer);
    }
    return undefined;
  }
  function inspectSubscribeTimers(fnNode) {
    function walk(node) {
      if (ts.isCallExpression(node)) {
        const name = globalName(node.expression);
        if (["setTimeout", "setInterval", "queueMicrotask"].includes(name)) {
          report("subscribe-async-timer", "useSyncExternalStore", member(unwrap(node.expression)) ?? unwrap(node.expression));
        }
      }
      ts.forEachChild(node, walk);
    }
    walk(fnNode.body);
  }
  function inspectSyncStore(call) {
    const [subscribeArg, snapshotArg] = call.arguments;
    if (snapshotArg) {
      const resolvedSnapshot = resolveCallback(snapshotArg);
      if (resolvedSnapshot && isConstantFunction(resolvedSnapshot)) {
        report("constant-snapshot", "useSyncExternalStore", snapshotArg);
      }
    }
    if (subscribeArg) {
      const resolvedSubscribe = resolveCallback(subscribeArg);
      if (resolvedSubscribe && resolvedSubscribe.body) inspectSubscribeTimers(resolvedSubscribe);
    }
  }
  function inspect(node, hook) {
    if (ts.isFunctionLike(node)) {
      const asyncToken = ts.getModifiers(node)?.find(mod => mod.kind === ts.SyntaxKind.AsyncKeyword);
      if (asyncToken) report("async-await", hook, asyncToken);
    } else if (ts.isAwaitExpression(node)) {
      report("async-await", hook, node);
    } else if (ts.isForOfStatement(node) && node.awaitModifier) {
      report("async-await", hook, node.awaitModifier);
    } else if (ts.isVoidExpression(node) && isVoidCallOperand(node.expression)) {
      report("void-call", hook, node);
    } else if (ts.isNewExpression(node)) {
      const name = globalName(node.expression);
      if (name === "AbortController") report("abort-controller", hook, node);
      if (name === "Promise") report("promise-chain", hook, node);
    } else if (ts.isCallExpression(node)) {
      const target = unwrap(node.expression);
      const property = member(target);
      const name = globalName(target);
      if (name === "fetch" || target.kind === ts.SyntaxKind.ImportKeyword) report("network-or-import", hook, property ?? target);
      if (["setTimeout", "setInterval", "queueMicrotask"].includes(name)) report("async-timer", hook, property ?? target);
      if (!property) return;
      const owner = globalName(target.expression);
      if (property.text === "abort" || (owner === "AbortSignal" && ["timeout", "any"].includes(property.text))) {
        report("abort-controller", hook, property);
      }
      if (owner === "Promise" || ["then", "catch", "finally"].includes(property.text)) report("promise-chain", hook, property);
    }
  }
  function visit(node, hook) {
    if (hook) inspect(node, hook);
    const detected = ts.isCallExpression(node) ? hookName(node) : undefined;
    if (detected === "useSyncExternalStore") inspectSyncStore(node);
    const effect = detected && effectNames.has(detected) ? detected : undefined;
    ts.forEachChild(node, child => visit(child, effect && child === node.arguments[0] ? effect : hook));
  }
  visit(source);
  return hits;
}

function groupFindings(hits, hunks, side) {
  return Map.groupBy(hits, ({ id, hook, line }) => {
    let unchangedLine = line;
    for (const [index, hunk] of hunks.entries()) {
      const { start, count } = hunk[side];
      if (line < start) break;
      if (line < start + count) return `hunk:${index}:${hook}:${id}`;
      unchangedLine -= count;
    }
    return `context:${unchangedLine}:${hook}:${id}`;
  });
}

function addedFindings(file, current, before, original) {
  const diff = spawnSync("git", ["diff", "--no-index", "--no-ext-diff", "--no-textconv", "--no-color",
    "--text", "--unified=0", "--inter-hunk-context=0", "--", "-", file], { ...options, input: original });
  if (diff.status !== 0 && diff.status !== 1) throw diff.error ?? Error(diff.stderr);
  const headers = diff.stdout.matchAll(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/gm);
  const hunks = Array.from(headers, ([, oldLine, oldCount, newLine, newCount]) => ({
    before: { start: Number(oldLine), count: Number(oldCount ?? 1) },
    after: { start: Number(newLine), count: Number(newCount ?? 1) },
  }));
  const removed = groupFindings(scan(before, original), hunks, "before");
  const result = [];
  for (const [key, added] of groupFindings(current, hunks, "after")) {
    if (added.length > (removed.get(key)?.length ?? 0)) result.push(...added);
  }
  return result;
}

function diffEntries(base, ...flags) {
  const changes = paths("diff", "--name-status", ...flags, base);
  const entries = new Map();
  for (let i = 0; i < changes.length;) {
    const status = changes[i++];
    const before = changes[i++];
    const file = status.startsWith("R") || status.startsWith("C") ? changes[i++] : before;
    entries.set(file, { status, before });
  }
  return entries;
}

function scanFile(file, cache) {
  if (!cache.has(file)) {
    const isSource = inScope(file) && lstatSync(file, { throwIfNoEntry: false })?.isFile();
    cache.set(file, isSource ? scan(file, readFileSync(file, "utf8")) : []);
  }
  return cache.get(file);
}

function changedFiles(base, cache) {
  const entries = diffEntries(base, "-B", "-M", "--diff-filter=ABCMRT");
  const claimedSources = new Set();
  for (const [file, { status, before }] of entries) {
    if (status.startsWith("C") && scanFile(file, cache).length > 0) claimedSources.add(before);
  }
  const hasStatus = status => entries.values().some(entry => entry.status === status);
  if (hasStatus("A") && hasStatus("M")) {
    for (const [file, copy] of diffEntries(base, "-C", "--diff-filter=C")) {
      if (entries.get(file)?.status !== "A" || entries.get(copy.before)?.status !== "M" || claimedSources.has(copy.before)) continue;
      if (!scanFile(file, cache).length) continue;
      entries.set(file, copy);
      claimedSources.add(copy.before);
    }
  }
  const files = new Map();
  for (const [file, { status, before }] of entries) {
    if ((status === "R100" || status === "C100") && inScope(before)) continue;
    const replaced = status.startsWith("M") && claimedSources.has(before);
    files.set(file, status === "A" || status === "T" || !inScope(before) || replaced ? undefined : before);
  }
  for (const file of paths("ls-files", "--others", "--exclude-standard")) files.set(file, undefined);
  return files;
}

function fixFor(hook) {
  if (hook === "useLayoutEffect") return layoutEffectFix;
  if (hook === "useSyncExternalStore") return syncStoreFix;
  return fix;
}

function check() {
  const { base: commit, error } = comparisonBase();
  if (error) return [error];
  const cache = new Map();
  const errors = [];
  for (const [file, before] of changedFiles(commit, cache)) {
    const current = scanFile(file, cache);
    if (!current.length) continue;
    const added = before ? addedFindings(file, current, before, git("show", `${commit}:${before}`)) : current;
    for (const { id, line, hook } of added) {
      errors.push(`${file}:${line} [use-effect-async/${id}] ${fixFor(hook)}`);
    }
  }
  return errors;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const errors = check();
  for (const error of errors) console.error(error);
  process.exitCode = Number(errors.length > 0);
}
