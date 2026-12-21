import type { ConfirmAction } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type { Pane } from "./generated/contract";
import { RpcError } from "./rpc";

async function confirmWorkingPane(confirm: ConfirmAction, title: string, message: string, apply: (confirmed: boolean) => Promise<void>) {
  try {
    await apply(false);
  } catch (error) {
    if (!(error instanceof RpcError) || error.code !== 1003) throw error;
    confirm({ title, message, confirmLabel: title, danger: true }, () => apply(true));
  }
}

export function closePane(client: Pick<ControlClient, "call">, pane: Pane, confirm: ConfirmAction, onClosed?: () => void) {
  return confirmWorkingPane(confirm, "Close pane", `Closing ${pane.name} will stop its running CLI process.`, async confirmed => {
    await client.call("pane.close", { id: pane.id, confirmWorking: confirmed });
    onClosed?.();
  });
}

export function changePaneRole(client: ControlClient, pane: Pane, roleId: string, confirm: ConfirmAction, onChanged: () => void) {
  return confirmWorkingPane(confirm, "Change role", `Reassigning ${pane.name} will stop its running CLI process.`, async confirmed => {
    await client.call("pane.changeRole", { paneId: pane.id, roleId, ...(confirmed && { confirmWorking: true }) });
    onChanged();
  });
}
