import { createContext, useContext, useEffect, useLayoutEffect } from "react";

export interface OverlayGuard {
  acquire(): () => void;
}

export const OverlayGuardContext = createContext<OverlayGuard | null>(null);

const useIsomorphicLayoutEffect = typeof document !== "undefined" ? useLayoutEffect : useEffect;

export function useOverlayPresence(active: boolean) {
  const acquire = useContext(OverlayGuardContext)?.acquire;
  useIsomorphicLayoutEffect(() => {
    if (!acquire || !active) return;
    return acquire();
  }, [acquire, active]);
}
