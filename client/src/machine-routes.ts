import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { WorkspaceStorage } from "./control-storage";
import type { Status } from "./control-client";
import type { Machine } from "./generated/contract";
import type { DesktopRegistration, MachineApi } from "./machine-api";

type LocalRoutes = Record<string, string>;

function readRoutes(storage?: WorkspaceStorage): LocalRoutes {
  try {
    const parsed: unknown = JSON.parse(storage?.getItem("troupe.machineRoutes") ?? "{}");
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: LocalRoutes = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === "string") out[key] = value;
    }
    return out;
  } catch {
    return {};
  }
}

function writeRoutes(routes: LocalRoutes, storage?: WorkspaceStorage) {
  try {
    storage?.setItem("troupe.machineRoutes", JSON.stringify(routes));
  } catch {
  }
}

export interface MachineRoutesHandle {
  localHc?: { supported: boolean; version?: string };
  desktopRegs: Record<string, DesktopRegistration>;
  routeError: string;
  installLocalHc(): Promise<void>;
  refreshRoutes(): void;
  removeLocalRoute(machine: Machine): Promise<void>;
}

export function useMachineRoutes(
  api: MachineApi | undefined,
  machines: Machine[],
  status: Status,
  storage: WorkspaceStorage | undefined = typeof window === "undefined" ? undefined : window.localStorage,
): MachineRoutesHandle {
  const [localHc, setLocalHc] = useState<{ supported: boolean; version?: string }>();
  const [desktopRegs, setDesktopRegs] = useState<Record<string, DesktopRegistration>>({});
  const [hcError, setHcError] = useState("");
  const [syncError, setSyncError] = useState("");
  const [refreshTick, setRefreshTick] = useState(0);
  const records = useRef<LocalRoutes>(readRoutes(storage));
  const machinesRef = useRef<Machine[]>(machines);
  machinesRef.current = machines;
  const cleanedIds = useRef(new Set<string>());
  const tasks = useRef(Promise.resolve());

  const lifetime = useRef<AbortSignal>(undefined);
  useLayoutEffect(() => {
    const controller = new AbortController();
    lifetime.current = controller.signal;
    return () => controller.abort();
  }, []);

  const runQueued = useCallback((work: (signal: AbortSignal) => Promise<void>) => {
    const signal = lifetime.current;
    const next = tasks.current.then(() => {
      if (signal && !signal.aborted) return work(signal);
    });
    tasks.current = next.then(() => undefined, () => undefined);
    return next;
  }, []);

  const routing = JSON.stringify(
    machines
      .filter(m => m.address.kind === "ssh")
      .map(m => [m.id, m.address.kind === "ssh" ? m.address.host : "", m.hcMachineId]),
  );

  useEffect(() => {
    if (!api) return;
    let active = true;
    setHcError("");
    void api.localHc().then(
      result => {
        if (!active) return;
        setHcError("");
        setLocalHc(result);
      },
      err => { if (active) setHcError(err instanceof Error ? err.message : String(err)); },
    );
    return () => { active = false; };
  }, [api, refreshTick]);

  useEffect(() => {
    if (!api || status !== "connected" || !localHc?.supported) return;
    let cancelled = false;
    setSyncError("");
    void runQueued(async signal => {
      const list: [string, string, string | null][] = JSON.parse(routing);
      for (const [id, core] of Object.entries(records.current)) {
        if (!list.some(([key]) => key === id)) {
          if (cancelled) return;
          const shared =
            list.some(([key, , expected]) => key !== id && (expected === core || records.current[key] === core))
            || machinesRef.current.some(m => m.id !== id && m.hcMachineId === core);
          if (!shared) {
            try {
              await api.remove(core);
              if (signal.aborted) return;
            } catch (err) {
              if (signal.aborted) return;
              if (!cancelled) setSyncError(err instanceof Error ? err.message : String(err));
              continue;
            }
          }
          delete records.current[id];
          writeRoutes(records.current, storage);
          cleanedIds.current.add(id);
          if (!cancelled) {
            setDesktopRegs(prev => {
              if (!(id in prev)) return prev;
              const next = { ...prev };
              delete next[id];
              return next;
            });
          }
        }
      }
      for (const [id, host, expected] of list) {
        if (cancelled) return;
        cleanedIds.current.delete(id);
        let result: DesktopRegistration;
        try {
          result = await api.register(host, expected ?? undefined);
        } catch (err) {
          result = { kind: "failed", message: err instanceof Error ? err.message : String(err) };
        }
        if (cancelled || signal.aborted) return;
        if (expected && records.current[id] && records.current[id] !== expected) {
          delete records.current[id];
          writeRoutes(records.current, storage);
        }
        if (result.kind === "ready") {
          records.current[id] = result.id;
          writeRoutes(records.current, storage);
        }
        if (!cancelled) setDesktopRegs(old => ({ ...old, [id]: result }));
      }
    }).catch(err => {
      if (!cancelled) setSyncError(err instanceof Error ? err.message : String(err));
    });
    return () => { cancelled = true; };
  }, [api, routing, status, localHc?.supported, refreshTick, runQueued, storage]);

  const installLocalHc = useCallback(async () => {
    const signal = lifetime.current;
    if (!api || !signal || signal.aborted) return;
    setHcError("");
    await api.installLocalHc();
    if (signal.aborted) return;
    const info = await api.localHc();
    if (!signal.aborted) setLocalHc(info);
  }, [api]);

  const refreshRoutes = useCallback(() => {
    setHcError("");
    setSyncError("");
    setRefreshTick(n => n + 1);
  }, []);

  const removeLocalRoute = useCallback(async (machine: Machine) => {
    if (!api || machine.address.kind !== "ssh") return;
    await runQueued(async signal => {
      if (cleanedIds.current.delete(machine.id)) return;
      const core = machine.hcMachineId ?? records.current[machine.id];
      if (!core) return;
      const shared =
        Object.entries(records.current).some(([id, known]) => id !== machine.id && known === core)
        || machinesRef.current.some(m => m.id !== machine.id && m.hcMachineId === core);
      if (!shared) {
        await api.remove(core);
        if (signal.aborted) return;
      }
      delete records.current[machine.id];
      writeRoutes(records.current, storage);
      setDesktopRegs(prev => {
        if (!(machine.id in prev)) return prev;
        const next = { ...prev };
        delete next[machine.id];
        return next;
      });
    });
  }, [api, runQueued, storage]);

  const routeError = hcError || syncError;
  return { localHc, desktopRegs, routeError, installLocalHc, refreshRoutes, removeLocalRoute };
}
