import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";

export function repositoryRules(root = process.cwd()) {
  try {
    return JSON.parse(readFileSync(join(root, "scripts/oss-exclude.json"), "utf8"));
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
    return { files: [], prefixes: [], commentIgnoredPrefixes: [] };
  }
}

export function excluded(path, rules) {
  return rules.files.includes(path) || rules.prefixes.some(prefix => path.startsWith(prefix));
}

function resolve(ref) {
  const result = spawnSync("git", ["rev-parse", "--verify", "--quiet", "--end-of-options", `${ref}^{commit}`], { encoding: "utf8" });
  if (result.error) throw result.error;
  return result.status === 0 ? result.stdout.trim() : undefined;
}

export function comparisonBase() {
  const requested = process.env.CONTRACT_BASE;
  const candidates = requested ? [requested] : [repositoryRules().baseRef, "origin/main", "HEAD"];
  for (const ref of candidates) {
    if (!ref) continue;
    const commit = resolve(ref);
    if (!commit) continue;
    const result = spawnSync("git", ["merge-base", "HEAD", commit], { encoding: "utf8" });
    if (result.error) throw result.error;
    if (result.status !== 0) return { error: `HEAD and ${ref} have no common history. Set CONTRACT_BASE to the target branch.` };
    return { base: result.stdout.trim() };
  }
  return { error: `Cannot find base branch ${requested || "HEAD"}. Run git fetch origin or set CONTRACT_BASE.` };
}

export function requireBase() {
  const { base, error } = comparisonBase();
  if (error) {
    console.error(error);
    process.exit(1);
  }
  return base;
}
