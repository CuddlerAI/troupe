import { useId, useState } from "react";
import { BrandMark } from "./brand-mark";
import type { ControlClient } from "./control-client";
import type { Snapshot } from "./generated/contract";
import type { DesktopFiles } from "./import-wizard";
import type { MachineApi } from "./machine-api";
import type { MachineRoutesHandle } from "./machine-routes";
import { ModalDialog } from "./modal-dialog";
import type { Notify } from "./toast-stack";
import { useControlMachineId } from "./machine-label";
import { MachinesAndModels } from "./machines-models";
import type { ModelVerification } from "./model-spec";
import {
  CreateProjectForm,
  initialProjectDraft,
  projectTarget,
  type ProjectDraftState,
} from "./create-project-form";

export function ProgressRing({ done, total }: { done: number; total: number }) {
  const r = 6;
  const c = 2 * Math.PI * r;
  const offset = c * (1 - (total ? done / total : 0));
  return <svg className="checklist-ring" viewBox="0 0 16 16" aria-hidden="true">
    <circle cx="8" cy="8" r={r} fill="none" stroke="var(--border-strong)" strokeWidth="1.8" />
    <circle
      cx="8"
      cy="8"
      r={r}
      fill="none"
      stroke={done === total ? "var(--green)" : "var(--foreground)"}
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeDasharray={c.toFixed(1)}
      strokeDashoffset={offset.toFixed(1)}
      transform="rotate(-90 8 8)"
    />
  </svg>;
}

export function setupProgress(snapshot: Pick<Snapshot, "cliProfiles" | "projects">): {
  step1Done: boolean;
  step2Done: boolean;
  done: number;
  total: number;
} {
  const step1Done = snapshot.cliProfiles.length > 0;
  const step2Done = snapshot.projects.length > 0;
  return { step1Done, step2Done, done: Number(step1Done) + Number(step2Done), total: 2 };
}

export function Onboarding({
  client,
  snapshot,
  step,
  onStepChange,
  onClose,
  onCreateStart,
  onCreated,
  verifications,
  onVerified,
  roleDefaultModels,
  api,
  routes,
  desktopFiles,
  onNotify,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  step: 1 | 2;
  onStepChange(step: 1 | 2): void;
  onClose(): void;
  onCreateStart(): void;
  onCreated(sessionId: string): void;
  verifications: Record<string, ModelVerification>;
  onVerified(key: string, result: ModelVerification): void;
  roleDefaultModels?: Record<string, string>;
  api?: MachineApi;
  routes?: MachineRoutesHandle;
  desktopFiles?: DesktopFiles;
  onNotify?: Notify;
}) {
  const formId = useId();
  const [draft, setDraft] = useState<ProjectDraftState>(() => initialProjectDraft(snapshot));
  const [busy, setBusy] = useState(false);
  const { plain, manager } = projectTarget(snapshot, draft, useControlMachineId(client));

  return (
    <ModalDialog className="ob-dialog" aria-labelledby="onboarding-title" onDismiss={onClose}>
      <div className="ob-inner">
        <div className="ob-head">
          <div className="brand-row">
            <BrandMark />
            <strong>Troupe</strong>
          </div>
          <span className="dim-copy">Change any time in Settings</span>
        </div>

        <div className="ob-progress" aria-label="Setup progress">
          <button
            type="button"
            className={step === 1 ? "ob-pill active" : "ob-pill done"}
            disabled={busy}
            aria-label="Step 1: Machines & Models"
            onClick={() => onStepChange(1)}
          />
          <button
            type="button"
            className={step === 2 ? "ob-pill active" : "ob-pill pending"}
            disabled={busy}
            aria-label="Step 2: Create Project & Team"
            onClick={() => onStepChange(2)}
          />
          <span className="ob-step-text">{step} of 2</span>
        </div>

        {step === 1 && <div className="ob-eyebrow">WELCOME TO TROUPE</div>}
        <h1 id="onboarding-title" className="ob-title">
          {step === 1 ? "Machines & Models" : "Create Project & Team"}
        </h1>
        <p className="ob-subtitle">
          {step === 1
            ? "CLIs and models are auto-detected on each machine. Enable the ones you want and test them anytime."
            : "Choose a folder on any connected machine and a model for your Manager. You can add a team later."}
        </p>

        <div className="ob-scroll">
          {step === 1
            ? <MachinesAndModels
                client={client}
                snapshot={snapshot}
                api={api}
                routes={routes}
                verifications={verifications}
                onVerified={onVerified}
                onNotify={onNotify}
                compact
              />
            : <CreateProjectForm
                formId={formId}
                busy={busy}
                setBusy={setBusy}
                onCreateStart={onCreateStart}
                onCreated={onCreated}
                client={client}
                snapshot={snapshot}
                draft={draft}
                onChange={setDraft}
                roleDefaultModels={roleDefaultModels}
                desktopFiles={desktopFiles}
                onNotify={onNotify}
                onGoToModels={() => onStepChange(1)}
              />}
        </div>

        <div className="ob-footer">
          <button type="button" className="btn btn-ghost" disabled={busy} onClick={onClose}>Set up later</button>
          <div className="ob-footer-right">
            {step === 2 && <>
              <button type="button" className="btn" disabled={busy} onClick={() => onStepChange(1)}>Back</button>
              <button type="button" className="btn" disabled={busy} onClick={onClose}>Skip for now</button>
            </>}
            {step === 1
              ? <button key="continue" type="button" className="btn btn-primary" onClick={() => onStepChange(2)}>Continue</button>
              : <button key="create" type="submit" form={formId} className="btn btn-primary" disabled={busy || (plain && !manager)}>
                  {busy ? "Creating..." : "Create & Start Chat"}
                </button>}
          </div>
        </div>
      </div>
    </ModalDialog>
  );
}
