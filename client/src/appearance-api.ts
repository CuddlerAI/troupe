export type Theme = "light" | "dark";
export interface Appearance {
  preference: Theme | "auto";
  terminalSurface: "dark-island" | "match-theme";
}
export interface AppearanceState extends Appearance {
  systemTheme: Theme;
}

export interface AppearanceApi {
  read(): AppearanceState | null;
  save(value: Appearance): AppearanceState | null;
  onChange(listener: () => void): () => void;
}

export const defaultAppearance: Appearance = { preference: "auto", terminalSurface: "dark-island" };

export function validAppearance(value: unknown): Appearance | null {
  if (!value || typeof value !== "object") return null;
  const { preference, terminalSurface } = value as Partial<Appearance>;
  if (preference !== "auto" && preference !== "light" && preference !== "dark") return null;
  if (terminalSurface !== "dark-island" && terminalSurface !== "match-theme") return null;
  return { preference, terminalSurface };
}

export function parseAppearance(raw: string | null): Appearance {
  try { return validAppearance(JSON.parse(raw ?? "null")) ?? defaultAppearance; }
  catch { return defaultAppearance; }
}

export function resolvedTheme({ preference, systemTheme }: AppearanceState): Theme {
  return preference === "auto" ? systemTheme : preference;
}
