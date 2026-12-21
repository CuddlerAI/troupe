import { requireBase } from "./repository.mjs";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

const apiPath = "protocol/openrpc.json";
const docPath = "protocol/client.md";

function undocumented(api, doc) {
  const methods = new Set();
  for (const [, resource, actions] of doc.matchAll(/\b(\w+)\.(\w+(?:\/\w+)*)\b/g)) {
    for (const action of actions.split("/")) methods.add(`${resource}.${action}`);
  }
  for (const [, resources] of doc.matchAll(/create\/get\/list\/update\/delete ([^.\n]+)/g)) {
    for (const [, resource] of resources.matchAll(/`(\w+)`/g)) {
      for (const action of ["create", "get", "list", "update", "delete"]) methods.add(`${resource}.${action}`);
    }
  }
  const table = doc.match(/^\|\s*kind\s*\|[^\n]*\n(?:\|[^\n]*\n?)+/m)?.[0] ?? "";
  const events = new Set([...table.matchAll(/^\|\s*`?(\w+)`?\s*\|/gm)].map(match => match[1]));
  return new Set([
    ...api.methods.map(method => method.name).filter(name => !methods.has(name)),
    ...api.components.schemas.Event.oneOf.flatMap(event => event.properties.kind.enum).filter(kind => !events.has(kind)),
  ]);
}

const git = (...args) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
const base = requireBase();
const existing = undocumented(JSON.parse(git("show", `${base}:${apiPath}`)), git("show", `${base}:${docPath}`));
const missing = undocumented(JSON.parse(readFileSync(apiPath, "utf8")), readFileSync(docPath, "utf8"));
for (const name of missing) {
  if (!existing.has(name)) {
    console.error(`Missing ${name} in ${docPath}. Document the method or describe the payload in the event table.`);
    process.exitCode = 1;
  }
}
