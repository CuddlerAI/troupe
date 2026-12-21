import type { ConfirmAction } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type { Machine, MachineDeleteResult } from "./generated/contract";
import { isRecord } from "./is-record";
import { RpcError } from "./rpc";

export function confirmMachineRemoval(
  confirm: ConfirmAction,
  client: ControlClient,
  machine: Machine,
  onRemoved: (result: MachineDeleteResult) => void | Promise<void>,
  beforeRemove?: () => void | Promise<void>,
) {
  const { id, address, config } = machine;
  const message = address.kind === "desktop"
    ? `Removing ${config.name} stops relaying and deletes its control-plane registration, Troupe-managed Skill copies, troupe- entries, and trust entries on ${address.clientId === client.clientId ? "this" : "that"} desktop. Your own files stay untouched.`
    : address.kind === "ssh" ? `Remove ${config.name} from the control plane and local desktop hc?`
    : `Remove ${config.name} from the control plane?`;
  confirm({ title: "Remove Machine", message, confirmLabel: "Remove", danger: true }, async () => {
    await beforeRemove?.();
    let result: MachineDeleteResult;
    try {
      result = await client.call("machine.delete", { id });
    } catch (error) {
      if (!(error instanceof RpcError) || error.code !== 1003) throw error;
      const reason = isRecord(error.data) && typeof error.data.reason === "string" && error.data.reason
        ? error.data.reason : error.message;
      confirm({ title: `Remove ${config.name} anyway?`, message: reason, confirmLabel: "Remove anyway", danger: true }, async () => {
        await onRemoved(await client.call("machine.delete", { id, confirmOauth: true }));
      });
      return;
    }
    await onRemoved(result);
  });
}
