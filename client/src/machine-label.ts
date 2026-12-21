import { useSyncExternalStore } from "react";
import type { ControlClient } from "./control-client";
import type { Machine } from "./generated/contract";

export function findMachine(machines: Machine[], id: string) {
  return machines.find(item => item.id === id || (item.hcMachineId != null && `machine:${item.hcMachineId}` === id));
}

export function machineCanSleep(machines: Machine[], id: string | undefined) {
  return id !== undefined && findMachine(machines, id)?.config.canSleep === true;
}

export function machineLabel(machines: Machine[], controlMachineId: string | null, id: string) {
  const machine = findMachine(machines, id);
  if (machine) return machine.config.name;
  if (controlMachineId == null) return id;
  return id === controlMachineId ? "Control plane" : `Unregistered machine ${id}`;
}

export function useControlMachineId(client: Pick<ControlClient, "store">) {
  const read = () => client.store.getState().controlMachineId;
  return useSyncExternalStore(client.store.subscribe, read, read);
}

export function useControlHostName(client: Pick<ControlClient, "store">) {
  const read = () => client.store.getState().controlHostName || "Control server";
  return useSyncExternalStore(client.store.subscribe, read, read);
}

export function useMachineLabel(client: Pick<ControlClient, "store">, machines: Machine[]) {
  const controlMachineId = useControlMachineId(client);
  return (id: string) => machineLabel(machines, controlMachineId, id);
}
