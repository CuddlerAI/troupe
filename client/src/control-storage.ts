export interface WorkspaceStorage extends Pick<Storage, "getItem"> {
  getItemOrThrow?(key: string): string | null;
  setItem(key: string, value: string): void | boolean;
}

export interface ControlStorage extends WorkspaceStorage {
  keys(prefix: string): string[];
  setItem(key: string, value: string): boolean;
  removeItem(key: string): boolean;
}

function keys(storage: Storage | undefined) {
  return storage ? Array.from({ length: storage.length }, (_, i) => storage.key(i))
    .filter((key): key is string => key !== null) : [];
}

function storageView(storage: Storage | undefined, prefix: string): ControlStorage {
  function getItemOrThrow(key: string) {
    if (!storage) throw Error("Local storage is unavailable.");
    return storage.getItem(prefix + key);
  }
  return {
    getItemOrThrow,
    getItem(key) {
      try { return getItemOrThrow(key); }
      catch { return null; }
    },
    setItem(key, value) {
      try { storage?.setItem(prefix + key, value); return !!storage; }
      catch { return false; }
    },
    removeItem(key) {
      try { storage?.removeItem(prefix + key); return !!storage; }
      catch { return false; }
    },
    keys(start) {
      try { return keys(storage).filter(key => key.startsWith(prefix + start)).map(key => key.slice(prefix.length)); }
      catch { return []; }
    },
  };
}

export function controlStorage(storage: Storage | undefined, scope: string): ControlStorage {
  const prefix = `troupe.control.${scope}.`;
  try {
    if (storage) {
      const legacyKeys = keys(storage).filter(key =>
        ["troupe.selectedSession", "troupe.roleDefaultModels", "troupe.machineRoutes"].includes(key) ||
        key.startsWith("troupe.terminals."));
      for (const key of legacyKeys) {
        const value = storage.getItem(key);
        if (value !== null && storage.getItem(prefix + key) === null) storage.setItem(prefix + key, value);
        storage.removeItem(key);
      }
    }
  } catch {}
  return storageView(storage, prefix);
}

export function browserStorage(scope?: string) {
  let storage: Storage | undefined;
  try { storage = window.localStorage; } catch {}
  return scope === undefined ? storageView(storage, "") : controlStorage(storage, scope);
}
