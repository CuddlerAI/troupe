import { createHash } from "node:crypto";
import { createReadStream, realpathSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import Ajv from "ajv";
import semver from "semver";
import { checkVersion } from "./check-version-sync.mjs";
import { checkContractVersion } from "./contract-version.mjs";

const targets = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "aarch64-apple-darwin", "x86_64-apple-darwin"];
const platforms = ["darwin-arm64", "darwin-x64"];

function record(properties) {
  return { type: "object", properties, required: Object.keys(properties), additionalProperties: false };
}

const text = { type: "string", minLength: 1 };
const asset = record({
  filename: text,
  sha256: { type: "string", pattern: "^[0-9a-f]{64}$" },
  size: { type: "integer", minimum: 1 },
});
const assets = keys => record(Object.fromEntries(keys.map(key => [key, asset])));
const schema = record({
  version: text, channel: text, tag: text, publishedAt: text, notes: { type: "string", pattern: "\\S" },
  contractVersion: { type: "string", pattern: "^sha256:[0-9a-f]{16}$" },
  desktop: assets(platforms), trp: assets(targets),
});

function versionChannel(version) {
  const prefix = semver.prerelease(version)?.[0]?.toString();
  if (!prefix) return "stable";
  if (prefix === "dev" || prefix === "stable" || !/^[a-z][a-z0-9-]*$/.test(prefix)) return "preview";
  return prefix;
}

async function identity(tag, commit) {
  const version = checkVersion();
  const legacy = /^trp-([a-z][a-z0-9-]*)-([0-9a-f]{12})$/.exec(tag);
  if (tag !== `v${version}` && (!legacy || legacy[2] !== commit)) {
    throw Error(`Invalid release tag ${tag}. Use v${version} or trp-<channel>-${commit}.`);
  }
  const channel = legacy?.[1] ?? versionChannel(version);
  const contractVersion = await checkContractVersion();
  return { version, channel, tag, contractVersion };
}

async function verify(directory, filename) {
  const path = join(directory, filename);
  const hash = createHash("sha256");
  let size = 0;
  for await (const chunk of createReadStream(path)) {
    hash.update(chunk);
    size += chunk.length;
  }
  const sha256 = hash.digest("hex");
  const sidecar = await readFile(path + ".sha256", "utf8");
  if (sidecar.trimEnd() !== `${sha256}  ${filename}`) {
    throw Error(`SHA-256 or filename mismatch for ${filename}. Rebuild and upload the matching artifact and checksum.`);
  }
  return { filename, sha256, size };
}

async function build(directory, tag, commit, publishedAt, notes) {
  const release = await identity(tag, commit);
  if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(publishedAt) ||
      !Number.isFinite(Date.parse(publishedAt)) || new Date(publishedAt).toISOString() !== publishedAt.replace("Z", ".000Z")) {
    throw Error("Use UTC for publishedAt, e.g. 2026-01-02T03:04:05Z.");
  }
  const trp = {};
  const desktop = {};
  for (const target of targets) trp[target] = await verify(directory, `trp-${target}`);
  for (const platform of platforms) {
    desktop[platform] = await verify(directory, `Troupe-${release.version}-${platform}.dmg`);
  }
  const manifest = { ...release, publishedAt, notes, desktop, trp };
  const ajv = new Ajv();
  if (!ajv.validate(schema, manifest)) throw Error(`Invalid release manifest. Check artifacts and release arguments. ${ajv.errorsText()}`);
  const sums = Object.values({ ...trp, ...desktop }).map(({ sha256, filename }) => `${sha256}  ${filename}\n`);
  await writeFile(join(directory, "SHA256SUMS"), sums.join(""));
  await writeFile(join(directory, "release-manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
}

async function main(args) {
  if (args[0] === "--identity") {
    if (args.length !== 3) throw Error("Usage: --identity <tag> <first-12-commit-characters>");
    console.log(JSON.stringify(await identity(args[1], args[2])));
    return;
  }
  if (args.length !== 5) throw Error("Usage: <artifact-directory> <tag> <first-12-commit-characters> <published-at> <release-notes>");
  await build(...args);
}

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  try {
    await main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
