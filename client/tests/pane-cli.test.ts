import assert from "node:assert/strict";
import test from "node:test";
import type { Cli, CliHealth, CliProfile } from "../src/generated/contract";
import { predictMoveCli } from "../src/pane-cli";

const profiles: CliProfile[] = (["agy", "codex", "claude"] as Cli[]).map(cli => ({
  id: cli + "-profile", config: { cli, model: cli, name: cli, flags: [] },
}));
const order = profiles.map(profile => profile.id);
function health(cli: Cli, versionStatus: CliHealth["versionStatus"], login: CliHealth["login"] = "loggedIn"): CliHealth {
  return { cli, versionStatus, login };
}

test("move prediction starts at the active frozen tier and stops at a compatible CLI even when login is required", () => {
  const predict = (...reports: CliHealth[]) => predictMoveCli(reports, profiles, order, "codex-profile");
  const earlier = health("agy", "supported");
  assert.equal(predict(earlier, health("codex", "supported")).label, "Ready (codex)");
  assert.equal(predict(earlier, health("codex", "belowBaseline"), health("claude", "supported")).label, "Will hand off to claude");
  assert.equal(predict(health("codex", "supported", "loggedOut"), health("claude", "supported")).label, "Sign-in required (codex)");
  assert.equal(predict(health("codex", "missing"), health("claude", "supported", "loggedOut")).label, "Sign-in required (claude)");
  assert.deepEqual(predict(earlier, health("codex", "missing"), health("claude", "belowBaseline")),
    { label: "No compatible CLI installed", available: false });
});

test("an unscanned target can be tried without claiming its CLI or login is ready", () => {
  assert.deepEqual(predictMoveCli([], profiles, order), { label: "CLI health unverified (agy)", available: true });
  assert.deepEqual(predictMoveCli([health("agy", "supported", "unknown")], profiles, order),
    { label: "CLI health unverified (agy)", available: true });
});
