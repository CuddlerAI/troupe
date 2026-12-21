const assert = require("node:assert/strict");
const test = require("node:test");
const { readdirSync, readFileSync } = require("node:fs");
const path = require("node:path");

const src = path.join(__dirname, "../src");
const fallback = /(machines?\.find\([^)]*\)|\bmachine)\?\.config\.name\s*\?\?/i;

test("Use machine-label.ts for all Machine names and fallbacks", () => {
  const found = [];
  for (const name of readdirSync(src).filter(name => /\.tsx?$/.test(name)).sort())
    readFileSync(path.join(src, name), "utf8").split("\n").forEach((line, index) => {
      if (fallback.test(line)) found.push(`client/src/${name}:${index + 1}`);
    });
  assert.deepEqual(found, [], "These locations show a raw machine:<id> for unknown Machines." +
    "Use useMachineLabel(client, machines) or machineLabel(machines, controlMachineId, id) from client/src/machine-label.ts\n" + found.join("\n"));
});
