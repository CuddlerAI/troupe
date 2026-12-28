import { useCallback, useRef, useState } from "react";
import type { ControlClient } from "./control-client";
import type { TeamRole } from "./generated/contract";
import { Icon } from "./icons";
import { buildCliOrder, closestModel, ModelCombobox, type ModelOption } from "./model-spec";

export function hasLockedModel(options: ModelOption[], order?: string[]) {
  return options.some(option => option.lockReason && order?.includes(option.id));
}

export function modelConflicts(options: ModelOption[], order: string[] | undefined, roles: TeamRole[]) {
  const managerLocked = hasLockedModel(options, order);
  const teamLocked = roles.some(role => hasLockedModel(options, role.cliOrder));
  const subject = managerLocked && teamLocked ? "Manager and Team models"
    : managerLocked ? "Manager models" : teamLocked ? "Team models" : "";
  return { managerLocked, teamLocked, subject };
}

export function alignedOrder(options: ModelOption[], order: TeamRole["cliOrder"]) {
  const aligned = order.map(id => hasLockedModel(options, [id]) ? closestModel(options, id)?.id ?? id : id);
  return buildCliOrder(aligned[0], aligned, new Set(aligned));
}

export async function alignManagerModels(client: ControlClient, managerId: string, options: ModelOption[]) {
  const manager = client.store.getState().snapshot.managers.find(item => item.id === managerId);
  if (!manager) throw Error("The Manager is no longer available.");
  const cliOrder = alignedOrder(options, manager.config.cliOrder);
  await client.call("manager.update", { id: manager.id, config: { ...manager.config, cliOrder } });
}

export function alignedRoles(options: ModelOption[], roles: TeamRole[]) {
  return roles.map(role => hasLockedModel(options, role.cliOrder)
    ? { ...role, cliOrder: alignedOrder(options, role.cliOrder) } : role);
}

export function AlignmentAlert({ subject, machineName, options, onAlign, busy }: {
  subject: string;
  machineName: string;
  options: ModelOption[];
  onAlign(): void;
  busy?: boolean;
}) {
  return <div className="alignment-alert" role="alert">
    <Icon name="warning" size={16} />
    <span>{subject} are configured for another Machine. This plain folder runs only on {machineName}.</span>
    {closestModel(options)
      ? <button type="button" className="btn btn-xs" disabled={busy} onClick={onAlign}>Align models to {machineName}</button>
      : <span>Enable a model on {machineName} in Machines &amp; Models.</span>}
  </div>;
}

export function ManagerRecovery({ machineName, options, current, onOpenModels, busy, onRecover }: {
  machineName: string;
  options: ModelOption[];
  current: string;
  onOpenModels(): void;
  busy: boolean;
  onRecover(profileId: string, updateDefault: boolean, signal: AbortSignal): Promise<void>;
}) {
  const [choice, setChoice] = useState<string>();
  const [updateDefault, setUpdateDefault] = useState(true);
  const selected = closestModel(options, choice ?? current);
  const request = useRef<AbortController | null>(null);
  const bindCard = useCallback((node: HTMLElement | null) => {
    if (node && selected?.id) return () => request.current?.abort();
  }, [selected?.id]);
  return <section ref={bindCard} className="manager-recovery" aria-label="Recover Manager">
    <strong><Icon name="warning" />Manager cannot start on another Machine</strong>
    <p>Cross-Machine execution requires a Git repository. This plain folder runs only on {machineName}.</p>
    {selected ? <>
      <div className="field combo-stacked">
        <div className="field-label">Switch to a model on {machineName}</div>
        <ModelCombobox compact ariaLabel="Recovery model" options={options} value={selected.id} disabled={busy} onChange={setChoice} />
      </div>
      <label>
        <input type="checkbox" checked={updateDefault} disabled={busy} onChange={event => setUpdateDefault(event.currentTarget.checked)} />
        <span>Also update Manager default model so future Sessions start on {machineName}</span>
      </label>
      <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => {
        const controller = new AbortController();
        request.current = controller;
        void onRecover(selected.id, updateDefault, controller.signal);
      }}>
        <Icon name="refresh" size={14} />{busy ? "Switching model..." : `Switch to ${machineName} & Relaunch`}
      </button>
    </> : <>
      <p>No models enabled on {machineName}. Enable a CLI Profile in Machines &amp; Models, then return here to relaunch.</p>
      <button type="button" className="btn btn-sm" onClick={onOpenModels}>Configure models</button>
    </>}
  </section>;
}
