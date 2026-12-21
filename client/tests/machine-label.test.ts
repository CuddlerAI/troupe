import assert from "node:assert/strict";
import test from "node:test";
import type { Machine } from "../src/generated/contract";
import { machineCanSleep, machineLabel } from "../src/machine-label";

const control = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
const other = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";
const machine = (id: string, name: string, hcMachineId: string | null): Machine => ({ id, config: { name, canSleep: false, profileId: null },
  address: { kind: "ssh", host: name }, hcMachineId, hcVersionStatus: "supported", setup: { kind: "ready" }, connection: "online",
  cliHealth: [], toolHealth: [] });

test("Resolve registered Machines by ID or hc core ID, label the local control plane and flag unregistered cores", () => {
  const machines = [machine("machine:worker", "worker", "a7f3c9e1d5b2048f6e1c3a9b7d5f2e08")];
  assert.equal(machineLabel(machines, control, "machine:worker"), "worker");
  assert.equal(machineLabel(machines, control, "machine:a7f3c9e1d5b2048f6e1c3a9b7d5f2e08"), "worker");
  assert.equal(machineLabel(machines, control, control), "Control plane");
  assert.equal(machineLabel(machines, control, other), "Unregistered machine " + other);
});

test("Display the registered Machine name for the local control plane", () => {
  assert.equal(machineLabel([machine("machine:desk", "GPU1", control.slice("machine:".length))], control, control), "GPU1");
});

test("Until the local ID is known show unknown IDs verbatim and registered names normally", () => {
  const machines = [machine("machine:worker", "worker", "a7f3c9e1d5b2048f6e1c3a9b7d5f2e08")];
  assert.equal(machineLabel(machines, null, control), control);
  assert.equal(machineLabel(machines, null, other), other);
  assert.equal(machineLabel(machines, null, "machine:a7f3c9e1d5b2048f6e1c3a9b7d5f2e08"), "worker");
});

test("only configured sleep-capable machines warn, including saved hc aliases", () => {
  const alwaysOn = machine("machine:control", "control", null);
  const laptop = { ...machine("machine:desk", "Laptop", "laptop-core"), config: { name: "Laptop", canSleep: true } };
  const machines = [alwaysOn, laptop];
  assert.equal(machineCanSleep(machines, laptop.id), true);
  assert.equal(machineCanSleep(machines, "machine:laptop-core"), true);
  assert.equal(machineCanSleep(machines, alwaysOn.id), false);
  assert.equal(machineCanSleep(machines, other), false);
});
