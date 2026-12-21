import { readFile, writeFile } from "node:fs/promises";
import { compile } from "json-schema-to-typescript";

const [source, destination] = process.argv.slice(2);
const document = JSON.parse(await readFile(source, "utf8"));

function object(properties, required = Object.keys(properties)) {
  return { type: "object", properties, required, additionalProperties: false };
}

function parameters(descriptors) {
  return object(
    Object.fromEntries(descriptors.map(({ name, schema }) => [name, schema])),
    descriptors.filter(({ required }) => required).map(({ name }) => name),
  );
}

const methods = Object.fromEntries(document.methods.map(({ name, params, result }) => [
  name, object({ params: parameters(params), result: result.schema }),
]));
const notifications = Object.fromEntries(document["x-notifications"].map(({ name, params }) => [
  name, parameters(params),
]));
const applicationErrors = Object.values(document.components.errors).map(({ code, data }) =>
  object({ code: { type: "integer", enum: [code] }, message: { type: "string" }, data }),
);
function rewriteRefs(value) {
  if (Array.isArray(value)) return value.map(rewriteRefs);
  if (!value || typeof value !== "object") return value;
  const result = {};
  for (const [key, child] of Object.entries(value)) {
    if (key === "$ref" && typeof child === "string" && child.startsWith("#/components/schemas/")) {
      result[key] = "#/$defs/" + child.slice("#/components/schemas/".length);
    } else {
      result[key] = rewriteRefs(child);
    }
  }
  return result;
}

const rawDefs = rewriteRefs(document.components.schemas);
for (const [name, definition] of Object.entries(rawDefs)) {
  definition.title = name;
}
const schema = rewriteRefs(object({
  applicationError: { title: "RpcApplicationError", oneOf: applicationErrors },
  methods: { title: "RpcMethods", ...object(methods) },
  notifications: { title: "RpcNotifications", ...object(notifications) },
}));
schema.$defs = rawDefs;
const types = await compile(schema, "ClientContract", {
  bannerComment: "// Generated from protocol/openrpc.json. Run make generate to update.",
  additionalProperties: false,
  maxItems: -1,
});
const version = JSON.stringify(document.info.version);
await writeFile(destination, `${types}\nexport const CONTRACT_VERSION = ${version} as const;\n`);
