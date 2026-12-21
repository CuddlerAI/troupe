import { readFileSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";
import semver from "semver";
import { getStaticTOMLValue, parseTOML } from "toml-eslint-parser";

export function checkVersion() {
  const cargo = getStaticTOMLValue(parseTOML(readFileSync("Cargo.toml", "utf8")));
  const version = cargo.workspace?.package?.version;
  const client = JSON.parse(readFileSync("client/package.json", "utf8")).version;
  const parsed = semver.parse(version);
  if (!parsed || parsed.build.length !== 0 || parsed.version !== version || version !== client) {
    throw Error(
      `Cargo.toml [workspace.package].version = ${JSON.stringify(version)}, client/package.json version = ${JSON.stringify(client)}.\n` +
      "Please match both versions using valid SemVer (e.g. 1.2.3 or 1.2.3-beta.1) without a v prefix or build metadata.",
    );
  }
  return version;
}

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  try {
    console.log(checkVersion());
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
