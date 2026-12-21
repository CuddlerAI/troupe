import { useEffect, useState } from "react";
import type { Activity, Worktree } from "./generated/contract";

export type ReadTerminal = (address: string, worktreeId: string) => Promise<string>;

function PreparationScreen({ address, worktreeId, readTerminal }: { address: string; worktreeId: string; readTerminal: ReadTerminal }) {
  const [screen, setScreen] = useState("Reading preparation terminal...");
  useEffect(() => {
    let current = true;
    readTerminal(address, worktreeId).then(output => {
      if (current) setScreen(output || "Terminal output is empty");
    }, error => {
      if (current) setScreen(`Failed to read preparation terminal: ${error instanceof Error ? error.message : String(error)}`);
    });
    return () => { current = false; };
  }, [address, worktreeId, readTerminal]);
  return <figure><figcaption>Preparation terminal · {address}</figcaption><pre>{screen}</pre></figure>;
}

export function PreparationFailure({ worktree, activity, readTerminal, retry, abandon }: {
  worktree: Worktree; activity: Extract<Activity, { kind: "blocked" }>; readTerminal: ReadTerminal;
  retry: () => void; abandon: () => void;
}) {
  if (!activity.actions.includes("retryPrepare")) return null;
  const terminal = worktree.prepareTerminal;
  return <section className="worktree-error" aria-label="Preparation failed">
    <h3>Preparation failed</h3><p>{activity.message}</p>
    {terminal && activity.actions.includes("openTerminal") && <PreparationScreen key={terminal.hcTerminalId}
      address={terminal.hcTerminalId} worktreeId={worktree.id} readTerminal={readTerminal} />}
    <div className="form-actions"><button type="button" className="btn btn-primary btn-sm" onClick={retry}>Retry preparation</button>
      {activity.actions.includes("abandon") && <button type="button" className="btn btn-sm" onClick={abandon}>Abandon</button>}</div>
  </section>;
}
