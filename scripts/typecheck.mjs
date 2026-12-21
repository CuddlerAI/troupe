import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

const cache = "../node_modules/.cache/troupe/typecheck.json";
const queries = new Set([
  "readFile", "fileExists", "directoryExists", "getDirectories", "readDirectory",
  "getAccessibleFileSystemEntries", "realpath", "getEnvironmentVariable",
]);

function digest(result) {
  return createHash("sha256").update(JSON.stringify(result) ?? "undefined").digest("hex");
}

function cacheMatches(system, compiler) {
  let saved;
  try {
    saved = JSON.parse(readFileSync(cache, "utf8"));
  } catch (error) {
    if (error.code === "ENOENT" || error instanceof SyntaxError) return false;
    throw error;
  }
  if (!Array.isArray(saved?.inputs) || !saved.inputs.length || saved.signature !== digest([compiler, saved.inputs])) return false;
  return saved.inputs.every(input => {
    if (!Array.isArray(input) || input.length !== 3) return false;
    const [method, args, hash] = input;
    if (!queries.has(method) || !Array.isArray(args) || typeof hash !== "string") return false;
    return digest(system[method](...args.map(arg => arg ?? undefined))) === hash;
  });
}

function checkAndSave(ts, compiler) {
  const inputs = new Map();
  const system = { ...ts.sys };
  for (const method of queries) {
    system[method] = (...args) => {
      const result = ts.sys[method](...args);
      inputs.set(JSON.stringify([method, args]), [method, args, digest(result)]);
      return result;
    };
  }
  system.exit = status => {
    process.exitCode = status;
    if (status !== 0) return;
    mkdirSync(dirname(cache), { recursive: true });
    const temp = cache + "." + process.pid;
    const entries = [...inputs.values()];
    writeFileSync(temp, JSON.stringify({ signature: digest([compiler, entries]), inputs: entries }));
    renameSync(temp, cache);
  };
  ts.executeCommandLine(system, () => {}, ["--noEmit"]);
}

const args = process.argv.slice(2);
if (args.length === 1 && args[0] === "--cache") {
  const { default: ts } = await import("typescript");
  ts.sys.setBlocking?.();
  const compiler = createHash("sha256")
    .update(readFileSync(new URL(import.meta.url)))
    .update(JSON.stringify([process.version, ts.version, process.cwd(), ts.sys.getExecutingFilePath(), ts.sys.useCaseSensitiveFileNames]))
    .digest("hex");
  if (!cacheMatches(ts.sys, compiler)) checkAndSave(ts, compiler);
} else {
  process.argv.splice(2, args.length, "--noEmit", ...args.filter(arg => arg !== "--cache"));
  await import("typescript/bin/tsc");
}
