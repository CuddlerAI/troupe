import type { ITheme, Terminal } from "@xterm/xterm";
import { appearance } from "./appearance";
import { resolvedTheme, type AppearanceState } from "./appearance-api";

const ansi = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"] as const;

export function terminalTheme(style: CSSStyleDeclaration): ITheme {
  const color = (name: string) => style.getPropertyValue("--terminal-" + name).trim();
  const theme: ITheme = {
    background: color("bg"), foreground: color("fg"), cursor: color("cursor"),
    cursorAccent: color("bg"), selectionBackground: color("selection"),
  };
  if (color("black")) {
    for (const name of ansi) {
      theme[name] = color(name);
      const bright = ("bright" + name[0].toUpperCase() + name.slice(1)) as `bright${Capitalize<typeof name>}`;
      theme[bright] = color("bright-" + name);
    }
  }
  return theme;
}

export function terminalFindColors() {
  const style = window.getComputedStyle(document.documentElement);
  const color = (name: string) => style.getPropertyValue("--terminal-find-" + name).trim();
  return {
    matchBackground: color("match"), activeMatchBackground: color("current"), activeMatchBorder: color("border"),
    matchOverviewRuler: color("match"), activeMatchColorOverviewRuler: color("border"),
  };
}

function lightSurface(state: AppearanceState) {
  return resolvedTheme(state) === "light" && state.terminalSurface === "match-theme";
}

export function themedTerminal(term: Terminal) {
  const apply = () => { term.options.theme = terminalTheme(window.getComputedStyle(document.documentElement)); };
  term.loadAddon({
    activate: apply,
    dispose: appearance.subscribe((next, previous) => {
      if (lightSurface(next) !== lightSurface(previous)) apply();
    }),
  });
  return term;
}
