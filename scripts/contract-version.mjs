import { createHash } from "node:crypto";
import { existsSync, realpathSync } from "node:fs";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const contractPath = "protocol/openrpc.json";
const clientContractPath = "client/src/generated/contract.ts";

function canonical(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) {
    return `[${value.map(item => (item === undefined ? "null" : canonical(item))).join(",")}]`;
  }
  const keys = Object.keys(value)
    .filter(key => value[key] !== undefined)
    .sort((a, b) => Buffer.compare(Buffer.from(a, "utf8"), Buffer.from(b, "utf8")));
  return `{${keys.map(key => `${JSON.stringify(key)}:${canonical(value[key])}`).join(",")}}`;
}

export function computeContractVersion(document) {
  const { info, ...rest } = document;
  const strippedInfo = info && typeof info === "object" && !Array.isArray(info)
    ? Object.fromEntries(Object.entries(info).filter(([key]) => key !== "version"))
    : info;
  const stripped = info === undefined ? rest : { ...rest, info: strippedInfo };
  const digest = createHash("sha256").update(canonical(stripped), "utf8").digest("hex");
  return `sha256:${digest.slice(0, 16)}`;
}

export async function checkContractVersion() {
  let raw;
  try {
    raw = await readFile(contractPath, "utf8");
  } catch (error) {
    throw Error(`Cannot read ${contractPath}: ${error.message}\nRun: make generate`);
  }
  let head;
  try {
    head = JSON.parse(raw);
  } catch (error) {
    throw Error(`${contractPath} is not valid JSON: ${error.message}\nRun: make generate`);
  }
  if (!head || typeof head !== "object" || Array.isArray(head)) {
    throw Error(`${contractPath} must be a JSON object.\nRun: make generate`);
  }
  const headVersion = head.info && typeof head.info === "object" && !Array.isArray(head.info)
    ? head.info.version
    : undefined;
  if (typeof headVersion !== "string" || headVersion.length === 0) {
    throw Error(`${contractPath} is missing info.version.\nRun: make generate`);
  }
  const expected = computeContractVersion(head);
  if (headVersion !== expected) {
    throw Error(
      `${contractPath} is version ${headVersion}, but its content hashes to ${expected}.\n` +
      `Run: make generate`,
    );
  }
  if (existsSync(clientContractPath)) {
    let clientSource;
    try {
      clientSource = await readFile(clientContractPath, "utf8");
    } catch (error) {
      throw Error(`Cannot read ${clientContractPath}: ${error.message}\nRun: make generate`);
    }
    const matches = [...clientSource.matchAll(/^export const CONTRACT_VERSION = ("(?:[^"\\]|\\.)*") as const;\r?$/gm)];
    const clientVersion = matches.length === 1 ? JSON.parse(matches[0][1]) : null;
    if (clientVersion !== expected) {
      throw Error(
        `${clientContractPath} has CONTRACT_VERSION ${clientVersion ?? "<missing>"}, ` +
        `but ${contractPath} hashes to ${expected}.\n` +
        `Run: make generate`,
      );
    }
  }
  return expected;
}

const isMain = process.argv[1]
  && realpathSync(path.resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url));
if (isMain) {
  try {
    await checkContractVersion();
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
