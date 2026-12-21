import { useState } from "react";
import type { ControlClient } from "./control-client";
import type { Machine, MachineProfile } from "./generated/contract";

export function profileProblem(machine: Machine, profiles: MachineProfile[]): string | undefined {
  const id = machine.config.profileId;
  if (!id) return "No Machine Profile selected";
  if (!profiles.some(profile => profile.id === id)) return `Machine Profile deleted (${id})`;
}

export function MachineProfilePicker({ client, machine, profiles }: {
  client: ControlClient; machine: Machine; profiles: MachineProfile[];
}) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const current = machine.config.profileId ?? "";
  const problem = profileProblem(machine, profiles);
  async function save(profileId: string) {
    setBusy(true);
    setMessage("");
    try {
      if (profileId) await client.call("machine.syncSkills", { machineId: machine.id, profileId });
      else await client.call("machine.update", { id: machine.id, config: { ...machine.config, profileId: null } });
    } catch (error) {
      const text = error instanceof Error ? error.message : String(error);
      const saved = client.store.getState().snapshot.machines.find(m => m.id === machine.id)?.config.profileId ?? "";
      const name = profiles.find(profile => profile.id === profileId)?.config.name;
      setMessage(profileId && saved === profileId ? `Selected Machine Profile "${name ?? profileId}", ${text}` : text);
    } finally {
      setBusy(false);
    }
  }
  return <div className="machine-profile" aria-label="Machine Profile">
    {profiles.length || current ? <label><span>Machine Profile</span>
      <select className="input" value={current} disabled={busy} onChange={event => void save(event.currentTarget.value)}>
        <option value="">None</option>
        {current && problem && <option value={current}>{problem}</option>}
        {profiles.map(profile => <option key={profile.id} value={profile.id}>{profile.config.name}</option>)}
      </select></label>
      : <p>No Machine Profiles yet; this Machine does not sync Skills.</p>}
    {message && <p role="alert">{message}</p>}
  </div>;
}
