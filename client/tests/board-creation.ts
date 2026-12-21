import type { Entity, Session } from "../src/generated/contract";
import { FakeControl } from "./fake-control";

export function creationScenario(machineName = "dev-box") {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  publish({
    resource: "machine",
    value: {
      id: "machine:m1",
      config: { name: machineName, canSleep: false, profileId: null },
      address: { kind: "ssh", host: "dev-box" },
      hcMachineId: "m1",
      hcVersion: "0.1.22",
      hcVersionStatus: "supported",
      setup: { kind: "ready" },
      connection: "online",
      cliHealth: [{ cli: "codex", version: "0.170.0", versionStatus: "supported", login: "loggedIn", models: [{ model: "gpt-5.4", levels: ["high"] }] }],
      toolHealth: [],
    },
  });
  publish({
    resource: "cliProfile",
    value: { id: "cli-profile:p1", config: { name: "dev-box · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:m1" } },
  });
  publish({
    resource: "role",
    value: { id: "role:rd", config: { name: "RD", instructions: "Code", writesCode: true } },
  });
  let seq = 0;
  control.handle("project.create", input => {
    const id = `project:p${++seq}`;
    const value = { id, hostingAccess: "ready" as const, config: input };
    publish({ resource: "project", value });
    return value;
  });
  control.handle("team.create", input => {
    const id = `team:t${++seq}`;
    const value = { id, projectId: input.projectId, config: input.config };
    publish({ resource: "team", value });
    return value;
  });
  control.handle("manager.create", input => {
    const id = `manager:m${++seq}`;
    const value = { id, projectId: input.projectId, config: input.config };
    publish({ resource: "manager", value });
    return value;
  });
  control.handle("session.create", input => {
    const id = `session:s${++seq}`;
    const value: Session = {
      id,
      managerId: input.managerId,
      managerShortId: `s${seq}`,
      name: input.name,
      phase: "draft",
      cliSessions: [],
      teamId: input.teamId ?? "",
      managerTerminal: { machineId: "machine:m1", hcTerminalId: `m1/${id}` },
      conversationState: { kind: "ready" },
      managerState: { kind: "known", activity: { kind: "idle" } },
    };
    publish({ resource: "session", value });
    return value;
  });
  return control;
}
