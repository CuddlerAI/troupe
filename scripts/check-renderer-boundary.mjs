import { requireBase } from "./repository.mjs";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { isBuiltin } from "node:module";
import path from "node:path";
import ts from "typescript";

const ROOT = "client/src";
const MAIN_ENTRY = "client/src/main.ts";
const PRELOAD_ENTRY = "client/src/preload.ts";
const RENDERER_ENTRY = "client/src/renderer.tsx";
const ENTRIES = [MAIN_ENTRY, PRELOAD_ENTRY, RENDERER_ENTRY];
const DEBT_FILE = "scripts/renderer-boundary-debt.json";
const SOURCE_EXT = /\.([cm]?[jt]sx?|d\.[cm]?ts)$/;
const GIT_MAX_BUFFER = 64 * 1024 * 1024;
const GLOBAL_REQUIRE_HOSTS = new Set(["window", "globalThis", "self", "module"]);
const GLOBAL_PROCESS_HOSTS = new Set(["window", "globalThis", "self"]);
const FIX_GUIDE = "Renderer imports of electron, Node built-ins and main-only files are prohibited, including type imports. Please move shared types into a shared module or use the preload API";
const DEBT_GUIDE = "Existing debt can only decrease. Update scripts/renderer-boundary-debt.json when resolving violations and use git mv or git add before checking renames";

function git(args, options = {}) {
  const result = spawnSync("git", args, {
    encoding: "utf8",
    maxBuffer: GIT_MAX_BUFFER,
    ...options,
  });
  if (result.error) throw result.error;
  return result;
}

function fail(message) {
  console.error(message);
  process.exit(1);
}

function isElectron(spec) {
  return spec === "electron" || spec.startsWith("electron/");
}

function isNodeBuiltin(spec) {
  return spec.startsWith("node:") || isBuiltin(spec);
}

function isNodeTypeDirective(spec) {
  return spec === "node" || spec.startsWith("node/") || isNodeBuiltin(spec);
}

function unwrapExpression(expr) {
  let current = expr;
  while (
    ts.isParenthesizedExpression(current) ||
    ts.isAsExpression(current) ||
    ts.isTypeAssertionExpression(current) ||
    ts.isNonNullExpression(current)
  ) {
    current = current.expression;
  }
  return current;
}

function memberAccess(expr) {
  const target = unwrapExpression(expr);
  if (ts.isPropertyAccessExpression(target)) {
    return { object: unwrapExpression(target.expression), name: target.name.text };
  }
  if (ts.isElementAccessExpression(target) && target.argumentExpression && ts.isStringLiteralLike(target.argumentExpression)) {
    return { object: unwrapExpression(target.expression), name: target.argumentExpression.text };
  }
  return null;
}

function isRequireExpression(expr) {
  const target = unwrapExpression(expr);
  if (ts.isIdentifier(target) && target.text === "require") return true;
  const member = memberAccess(target);
  if (!member) return false;
  if (member.name === "require" && ts.isIdentifier(member.object) && GLOBAL_REQUIRE_HOSTS.has(member.object.text)) {
    return true;
  }
  return false;
}

function isDynamicLoaderCall(expr) {
  const target = unwrapExpression(expr);
  if (target.kind === ts.SyntaxKind.ImportKeyword) return true;
  if (isRequireExpression(target)) return true;
  const member = memberAccess(target);
  if (!member) return false;
  if (member.name === "resolve" && isRequireExpression(member.object)) return true;
  if (member.name === "getBuiltinModule") {
    if (ts.isIdentifier(member.object) && member.object.text === "process") return true;
    const owner = memberAccess(member.object);
    if (owner && owner.name === "process" && ts.isIdentifier(owner.object) && GLOBAL_PROCESS_HOSTS.has(owner.object.text)) {
      return true;
    }
  }
  return false;
}

function isImportDeclarationTypeOnly(node) {
  const clause = node.importClause;
  if (!clause) return false;
  if (clause.isTypeOnly) return true;
  if (
    !clause.name &&
    clause.namedBindings &&
    ts.isNamedImports(clause.namedBindings) &&
    clause.namedBindings.elements.length > 0 &&
    clause.namedBindings.elements.every(element => element.isTypeOnly)
  ) {
    return true;
  }
  return false;
}

function isExportDeclarationTypeOnly(node) {
  if (node.isTypeOnly) return true;
  if (
    node.exportClause &&
    ts.isNamedExports(node.exportClause) &&
    node.exportClause.elements.length > 0 &&
    node.exportClause.elements.every(element => element.isTypeOnly)
  ) {
    return true;
  }
  return false;
}

function extractReferences(fileName, sourceText) {
  const sf = ts.createSourceFile(fileName, sourceText, ts.ScriptTarget.Latest, true);
  const refs = [];
  function record(pos, spec, syntaxTypeOnly, directive = null) {
    const line = sf.getLineAndCharacterOfPosition(pos).line + 1;
    refs.push({ spec, line, syntaxTypeOnly, directive });
  }
  for (const ref of sf.referencedFiles) {
    const spec = ref.fileName.startsWith(".") || ref.fileName.startsWith("/") ? ref.fileName : `./${ref.fileName}`;
    record(ref.pos, spec, true, "path");
  }
  for (const ref of sf.typeReferenceDirectives) {
    record(ref.pos, ref.fileName, true, "types");
  }
  function visit(node) {
    if (ts.isImportDeclaration(node) && ts.isStringLiteralLike(node.moduleSpecifier)) {
      record(node.getStart(sf), node.moduleSpecifier.text, isImportDeclarationTypeOnly(node));
    } else if (ts.isExportDeclaration(node) && node.moduleSpecifier && ts.isStringLiteralLike(node.moduleSpecifier)) {
      record(node.getStart(sf), node.moduleSpecifier.text, isExportDeclarationTypeOnly(node));
    } else if (
      ts.isImportEqualsDeclaration(node) &&
      ts.isExternalModuleReference(node.moduleReference) &&
      ts.isStringLiteralLike(node.moduleReference.expression)
    ) {
      record(node.getStart(sf), node.moduleReference.expression.text, Boolean(node.isTypeOnly));
    } else if (
      ts.isImportTypeNode(node) &&
      ts.isLiteralTypeNode(node.argument) &&
      ts.isStringLiteralLike(node.argument.literal)
    ) {
      record(node.getStart(sf), node.argument.literal.text, true);
    } else if (
      ts.isCallExpression(node) &&
      node.arguments.length >= 1 &&
      ts.isStringLiteralLike(node.arguments[0]) &&
      isDynamicLoaderCall(node.expression)
    ) {
      record(node.getStart(sf), node.arguments[0].text, false);
    }
    ts.forEachChild(node, visit);
  }
  visit(sf);
  return refs;
}

function resolveLocal(fromFile, spec, filesMap) {
  if (spec !== "." && spec !== ".." && !spec.startsWith("./") && !spec.startsWith("../")) {
    return null;
  }
  const dirOnly = spec === "." || spec === ".." || spec.endsWith("/");
  const normalized = path.posix.normalize(path.posix.join(path.posix.dirname(fromFile), spec));
  const cleanBase = normalized.endsWith("/") ? normalized.slice(0, -1) : normalized;
  const exts = [".ts", ".tsx", ".mts", ".cts", ".d.ts", ".d.mts", ".d.cts", ".js", ".jsx", ".mjs", ".cjs"];
  const candidates = [];
  if (!dirOnly) {
    const mapped = [
      [/\.js$/, [".ts", ".tsx", ".d.ts", ".js"]],
      [/\.jsx$/, [".tsx", ".d.ts", ".jsx"]],
      [/\.mjs$/, [".mts", ".d.mts", ".mjs"]],
      [/\.cjs$/, [".cts", ".d.cts", ".cjs"]],
    ];
    let matchedExt = false;
    for (const [pattern, replacements] of mapped) {
      if (pattern.test(cleanBase)) {
        matchedExt = true;
        const stem = cleanBase.replace(pattern, "");
        for (const ext of replacements) candidates.push(stem + ext);
        break;
      }
    }
    if (!matchedExt) {
      candidates.push(cleanBase);
      for (const ext of exts) candidates.push(cleanBase + ext);
    }
  }
  for (const ext of exts) candidates.push(path.posix.join(cleanBase, "index" + ext));
  for (const candidate of candidates) {
    if (filesMap.has(candidate)) return candidate;
  }
  return null;
}

function edgeKey(file, target) {
  return `${file}\0${target}`;
}

function compareEdges(a, b) {
  if (a.file !== b.file) return a.file < b.file ? -1 : 1;
  if (a.target !== b.target) return a.target < b.target ? -1 : 1;
  return 0;
}

function forbiddenKind(ref) {
  if (ref.directive === "types") {
    if (isElectron(ref.spec)) return "electron";
    if (isNodeTypeDirective(ref.spec)) return "node";
    return null;
  }
  if (ref.directive === "path") return null;
  if (isElectron(ref.spec)) return "electron";
  if (isNodeBuiltin(ref.spec)) return "node";
  return null;
}

function analyzeFiles(filesMap, protectedBaseMainOnly = new Set()) {
  const missingEntries = ENTRIES.filter(entry => !filesMap.has(entry));
  if (missingEntries.length > 0) {
    return { missingEntries, mainOnly: new Set(), forbidden: [], mainOnlyEdges: new Map() };
  }
  const vfs = new Map([...filesMap].map(([file, text]) => ["/" + file, text]));
  const options = {
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.Node16,
    moduleResolution: ts.ModuleResolutionKind.Node16,
    jsx: ts.JsxEmit.ReactJSX,
    allowJs: true,
    noLib: true,
    types: [],
    outDir: "/__out__",
  };
  const host = {
    getSourceFile(fileName, languageVersion) {
      const text = vfs.get(fileName);
      return text !== undefined ? ts.createSourceFile(fileName, text, languageVersion, true) : undefined;
    },
    getDefaultLibFileName: () => "/lib.d.ts",
    writeFile: () => {},
    getCurrentDirectory: () => "/",
    getCanonicalFileName: fileName => fileName,
    useCaseSensitiveFileNames: () => true,
    getNewLine: () => "\n",
    fileExists: fileName => vfs.has(fileName),
    readFile: fileName => vfs.get(fileName),
    directoryExists(dirName) {
      if (dirName === "/") return true;
      const prefix = dirName.endsWith("/") ? dirName : dirName + "/";
      for (const key of vfs.keys()) {
        if (key.startsWith(prefix)) return true;
      }
      return false;
    },
    getDirectories: () => [],
  };
  const program = ts.createProgram([...vfs.keys()], options, host);
  const runtimeCache = new Map();
  const refsCache = new Map();

  function sourceRefs(file) {
    if (refsCache.has(file)) return refsCache.get(file);
    const refs = extractReferences(file, filesMap.get(file));
    refsCache.set(file, refs);
    return refs;
  }

  function runtimeLocalDeps(file) {
    if (runtimeCache.has(file)) return runtimeCache.get(file);
    const sf = program.getSourceFile("/" + file);
    let emitted = null;
    if (sf) program.emit(sf, (_outName, data) => { emitted = data; });
    const deps = new Set();
    if (emitted !== null) {
      for (const ref of extractReferences(file + ".emitted.js", emitted)) {
        if (ref.syntaxTypeOnly) continue;
        const target = resolveLocal(file, ref.spec, filesMap);
        if (target) deps.add(target);
      }
    }
    runtimeCache.set(file, deps);
    return deps;
  }

  function runtimeClosure(entry, stopAt = new Set()) {
    const visited = new Set();
    const queue = [entry];
    while (queue.length > 0) {
      const current = queue.shift();
      if (visited.has(current)) continue;
      visited.add(current);
      for (const dep of runtimeLocalDeps(current)) {
        if (stopAt.has(dep)) continue;
        if (!visited.has(dep)) queue.push(dep);
      }
    }
    return visited;
  }

  const mainRuntime = runtimeClosure(MAIN_ENTRY);
  const preloadRuntime = runtimeClosure(PRELOAD_ENTRY);
  const protectedMainOnly = new Set(
    [...protectedBaseMainOnly].filter(file => mainRuntime.has(file) && !preloadRuntime.has(file)),
  );
  const rendererRuntime = runtimeClosure(RENDERER_ENTRY, protectedMainOnly);
  const mainOnly = new Set(
    [...mainRuntime].filter(file => !preloadRuntime.has(file) && !rendererRuntime.has(file)),
  );
  for (const file of protectedMainOnly) mainOnly.add(file);

  const rendererReachable = new Set(rendererRuntime);
  const queue = [...rendererRuntime];
  while (queue.length > 0) {
    const current = queue.shift();
    for (const ref of sourceRefs(current)) {
      if (ref.directive === "types") continue;
      const target = resolveLocal(current, ref.spec, filesMap);
      if (!target || mainOnly.has(target) || preloadRuntime.has(target)) continue;
      if (!rendererReachable.has(target)) {
        rendererReachable.add(target);
        queue.push(target);
      }
    }
  }

  const forbidden = [];
  const mainOnlyEdges = new Map();
  for (const file of [...rendererReachable].sort()) {
    const seenForbidden = new Set();
    const runtimeDeps = rendererRuntime.has(file) ? runtimeLocalDeps(file) : new Set();
    for (const ref of sourceRefs(file)) {
      const kind = forbiddenKind(ref);
      if (kind) {
        const key = `${ref.line}\0${kind}\0${ref.spec}`;
        if (!seenForbidden.has(key)) {
          seenForbidden.add(key);
          forbidden.push({ kind, file, line: ref.line, target: ref.spec });
        }
        continue;
      }
      if (ref.directive === "types") continue;
      const target = resolveLocal(file, ref.spec, filesMap);
      if (target && mainOnly.has(target)) {
        const key = edgeKey(file, target);
        const isRuntimeTarget = runtimeDeps.has(target);
        const existing = mainOnlyEdges.get(key);
        if (existing) {
          if (!existing.lines.includes(ref.line)) existing.lines.push(ref.line);
          if (isRuntimeTarget && !ref.syntaxTypeOnly && !existing.runtimeLines.includes(ref.line)) {
            existing.runtimeLines.push(ref.line);
          }
          if (isRuntimeTarget) existing.runtime = true;
        } else {
          mainOnlyEdges.set(key, {
            file,
            target,
            lines: [ref.line],
            runtimeLines: isRuntimeTarget && !ref.syntaxTypeOnly ? [ref.line] : [],
            runtime: isRuntimeTarget,
          });
        }
      }
    }
  }
  return { missingEntries: [], mainOnly, forbidden, mainOnlyEdges };
}

function loadDebt() {
  if (!existsSync(DEBT_FILE)) {
    return { edges: new Map(), formatErrors: [`Missing debt file ${DEBT_FILE}`] };
  }
  let parsed;
  try {
    parsed = JSON.parse(readFileSync(DEBT_FILE, "utf8"));
  } catch (error) {
    return { edges: new Map(), formatErrors: [`Cannot parse debt file ${DEBT_FILE}: ${error.message}`] };
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { edges: new Map(), formatErrors: [`${DEBT_FILE} must be an object keyed by source file`] };
  }
  const edges = new Map();
  const formatErrors = [];
  for (const [file, targets] of Object.entries(parsed)) {
    if (!Array.isArray(targets) || targets.length === 0) {
      formatErrors.push(`${file} in ${DEBT_FILE} must be a nonempty array. When cleared, remove the entire key`);
      continue;
    }
    const seenTargets = new Set();
    for (const target of targets) {
      if (typeof target !== "string" || !target) {
        formatErrors.push(`Invalid target ${JSON.stringify(target)} for ${file} in ${DEBT_FILE}`);
        continue;
      }
      if (isElectron(target) || isNodeBuiltin(target)) {
        formatErrors.push(`${DEBT_FILE} cannot record electron or Node built-ins: ${file} -> ${target}`);
        continue;
      }
      if (seenTargets.has(target)) {
        formatErrors.push(`Duplicate ${target} for ${file} in ${DEBT_FILE}. Deduplicate to reduce debt`);
        continue;
      }
      seenTargets.add(target);
      edges.set(edgeKey(file, target), { file, target });
    }
  }
  return { edges, formatErrors };
}

function readWorktreeFiles() {
  const ls = git(["ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", ROOT]);
  if (ls.status !== 0) fail(`Cannot list workspace files: ${ls.stderr.trim()}`);
  const filesMap = new Map();
  for (const file of ls.stdout.split("\0").filter(Boolean)) {
    if (!SOURCE_EXT.test(file)) continue;
    if (!lstatSync(file, { throwIfNoEntry: false })?.isFile()) continue;
    filesMap.set(file, readFileSync(file, "utf8"));
  }
  return filesMap;
}

function readTreeFiles(commit) {
  const ls = git(["ls-tree", "-r", "--name-only", "-z", commit, "--", ROOT]);
  if (ls.status !== 0) fail(`Cannot read tree for ${commit}: ${ls.stderr.trim()}`);
  const paths = ls.stdout.split("\0").filter(file => file && SOURCE_EXT.test(file));
  const filesMap = new Map();
  if (paths.length === 0) return filesMap;
  const input = paths.map(file => `${commit}:${file}\n`).join("");
  const batch = git(["cat-file", "--batch"], { encoding: undefined, input: Buffer.from(input, "utf8") });
  if (batch.status !== 0) fail(`Cannot read files for ${commit}: ${batch.stderr.toString("utf8").trim()}`);
  const buf = batch.stdout;
  let offset = 0;
  for (const file of paths) {
    const nl = buf.indexOf(10, offset);
    if (nl < 0) fail(`Unexpected end of output reading ${commit}:${file}`);
    const header = buf.subarray(offset, nl).toString("utf8");
    const parts = header.split(" ");
    if (parts.length < 3 || parts[1] !== "blob") {
      fail(`Unexpected object header ${header} reading ${commit}:${file}`);
    }
    const size = Number(parts[2]);
    const start = nl + 1;
    const end = start + size;
    filesMap.set(file, buf.subarray(start, end).toString("utf8"));
    offset = end + 1;
  }
  return filesMap;
}

function readRenames(base) {
  const diff = git(["diff", "--find-renames=100%", "--diff-filter=R", "--name-status", "-z", base, "--", ROOT]);
  if (diff.status !== 0) fail(`Cannot read renames against ${base}: ${diff.stderr.trim()}`);
  const entries = diff.stdout.split("\0").filter(Boolean);
  const originalPath = new Map();
  for (let i = 0; i < entries.length; i += 3) {
    const [, from, to] = entries.slice(i, i + 3);
    if (from && to && SOURCE_EXT.test(from) && SOURCE_EXT.test(to)) {
      originalPath.set(to, from);
    }
  }
  return originalPath;
}

function hasClientSrcDiffFromBase(base) {
  const diff = git(["diff", "--name-only", "-z", base, "--", ROOT]);
  if (diff.status !== 0) return true;
  if (diff.stdout.split("\0").some(file => file && SOURCE_EXT.test(file))) return true;
  const untracked = git(["ls-files", "--others", "--exclude-standard", "-z", "--", ROOT]);
  if (untracked.status !== 0) return true;
  return untracked.stdout.split("\0").some(file => file && SOURCE_EXT.test(file));
}

if (git(["rev-parse", "--is-inside-work-tree"]).stdout.trim() !== "true") {
  fail("Run renderer boundary checks inside a Git repository to compare against the integration branch");
}
const base = requireBase();

const { edges: debtEdges, formatErrors } = loadDebt();
const worktreeFiles = readWorktreeFiles();
const missingEntries = ENTRIES.filter(entry => !worktreeFiles.has(entry));
if (missingEntries.length > 0) {
  fail(`Missing entry files: ${missingEntries.join(", ")}`);
}

const originalPath = readRenames(base);
const compareWithBase = hasClientSrcDiffFromBase(base);
const cacheFile = "node_modules/.cache/troupe/renderer-boundary.sha256";
let fingerprint;
if (process.argv.includes("--cache")) {
  fingerprint = createHash("sha256")
    .update(readFileSync(new URL(import.meta.url)))
    .update(JSON.stringify([
      process.version, ts.version, base, compareWithBase, [...originalPath],
      [...worktreeFiles], [...debtEdges], formatErrors,
    ]))
    .digest("hex");
  try {
    if (readFileSync(cacheFile, "utf8") === fingerprint) process.exit(0);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }
}
let baseResult;
let worktreeResult;
if (compareWithBase) {
  baseResult = analyzeFiles(readTreeFiles(base));
  const protectedBaseMainOnly = new Set();
  for (const file of worktreeFiles.keys()) {
    if (baseResult.mainOnly.has(originalPath.get(file) ?? file)) {
      protectedBaseMainOnly.add(file);
    }
  }
  worktreeResult = analyzeFiles(worktreeFiles, protectedBaseMainOnly);
} else {
  worktreeResult = analyzeFiles(worktreeFiles);
  baseResult = worktreeResult;
}

const errors = [...formatErrors];
let hasBoundaryViolation = false;
let hasDebtViolation = formatErrors.length > 0;

for (const item of worktreeResult.forbidden) {
  if (item.kind === "electron") {
    errors.push(`${item.file}:${item.line} imports electron module ${JSON.stringify(item.target)}`);
  } else {
    errors.push(`${item.file}:${item.line} imports Node built-in ${JSON.stringify(item.target)}`);
  }
  hasBoundaryViolation = true;
}

for (const edge of [...worktreeResult.mainOnlyEdges.values()].sort(compareEdges)) {
  const { file, target, lines, runtimeLines, runtime } = edge;
  const key = edgeKey(file, target);
  const baseFrom = originalPath.get(file) ?? file;
  const baseTo = originalPath.get(target) ?? target;
  const inDebt = debtEdges.has(key);
  const inBase = baseResult.mainOnlyEdges.has(edgeKey(baseFrom, baseTo));
  if (runtime) {
    const line = runtimeLines[0] ?? lines[0];
    const suffix = inDebt ? "(debt covers existing type imports only, runtime imports are forbidden)" : "";
    errors.push(`${file}:${line} runtime import of main-only file ${target}${suffix}`);
    hasBoundaryViolation = true;
  } else if (!inDebt) {
    errors.push(`${file}:${lines[0]} imports main-only file ${target}`);
    hasBoundaryViolation = true;
  } else if (!inBase) {
    errors.push(`${file}:${lines[0]} imports main-only file ${target} (outside the base debt limit, do not increase ${DEBT_FILE})`);
    hasBoundaryViolation = true;
    hasDebtViolation = true;
  }
}

for (const { file, target } of [...debtEdges.values()].sort(compareEdges)) {
  if (!worktreeResult.mainOnlyEdges.has(edgeKey(file, target))) {
    errors.push(`${file} -> ${target}  debt cleared or redundant. Remove from ${DEBT_FILE} to reduce debt`);
    hasDebtViolation = true;
  }
}

if (errors.length > 0) {
  for (const error of errors) console.error(error);
  if (hasBoundaryViolation) console.error(FIX_GUIDE);
  if (hasDebtViolation) console.error(DEBT_GUIDE);
  process.exit(1);
}
if (fingerprint) {
  mkdirSync(path.dirname(cacheFile), { recursive: true });
  const temp = cacheFile + "." + process.pid;
  writeFileSync(temp, fingerprint);
  renameSync(temp, cacheFile);
}
