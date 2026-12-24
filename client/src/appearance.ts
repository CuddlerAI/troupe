import { createStore } from "zustand/vanilla";
import { parseAppearance, resolvedTheme, type Appearance, type AppearanceApi, type AppearanceState } from "./appearance-api";
import { browserStorage, type WorkspaceStorage } from "./control-storage";

const key = "troupe.appearance.v1";

export function createAppearance(root: HTMLElement | undefined, storage: WorkspaceStorage, media?: MediaQueryList, api?: AppearanceApi) {
  const systemTheme = (): AppearanceState["systemTheme"] => media?.matches === false ? "light" : "dark";
  const store = createStore<AppearanceState>(() => api?.read() ?? {
    ...parseAppearance(storage.getItem(key)), systemTheme: systemTheme(),
  });

  function apply(state: AppearanceState) {
    if (!root) return;
    const theme = resolvedTheme(state);
    root.dataset.theme = theme;
    root.dataset.terminalSurface = state.terminalSurface;
    root.style.colorScheme = theme;
    root.classList.toggle("dark", theme === "dark");
  }

  apply(store.getState());
  store.subscribe(apply);
  const refresh = () => {
    const next = api ? api.read() : { systemTheme: systemTheme() };
    if (next) store.setState(next);
  };
  const unsubscribe = api?.onChange(refresh);
  if (!api) media?.addEventListener?.("change", refresh);

  function update(change: Partial<Appearance>) {
    const { preference, terminalSurface } = { ...store.getState(), ...change };
    const value = { preference, terminalSurface };
    const next = api ? api.save(value) : { ...value, systemTheme: systemTheme() };
    if (!next) return;
    storage.setItem(key, JSON.stringify(value));
    store.setState(next);
  }
  return {
    getState: store.getState, getInitialState: store.getInitialState, subscribe: store.subscribe, update,
    dispose() {
      unsubscribe?.();
      if (!api) media?.removeEventListener?.("change", refresh);
    },
  };
}

export const appearance = createAppearance(globalThis.document?.documentElement, browserStorage(),
  globalThis.window?.matchMedia?.("(prefers-color-scheme: dark)"), globalThis.window?.troupe?.appearance);
