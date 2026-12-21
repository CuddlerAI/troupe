import { useState } from "react";

export function useRequest() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  function clearError() {
    setError("");
  }
  async function run(request: () => Promise<unknown>) {
    if (busy) return;
    setBusy(true);
    clearError();
    try { await request(); }
    catch (e) { setError(e instanceof Error ? e.message : String(e)); }
    finally { setBusy(false); }
  }
  return { busy, error, run, clearError };
}
