import { Terminal } from "@xterm/headless";
import type { HcLink } from "../../src/hc-link";
import { userInput } from "../../src/terminal-input";
import type { PaneSource, PaneScreen, PaneTerminal } from "../../src/terminal-pool";
import { HISTORY_LINES } from "../../src/terminal-tiers";

export class HeadlessScreen implements PaneScreen {
  readonly terminal = new Terminal({ cols: 80, rows: 24, scrollback: HISTORY_LINES, allowProposedApi: true });
  accelerated = false;
  disposed = false;

  constructor(readonly pane: PaneTerminal) {
    userInput(this.terminal, bytes => pane.type(bytes));
  }

  write(data: Uint8Array, parsed: () => void) { this.terminal.write(data, parsed); }
  resize(cols: number, rows: number) {
    if (this.terminal.cols !== cols || this.terminal.rows !== rows) this.terminal.resize(cols, rows);
  }
  accelerate(on: boolean) { this.accelerated = on; }
  dispose() {
    this.disposed = true;
    this.terminal.dispose();
  }

  lines(from = 0) {
    const buffer = this.terminal.buffer.active;
    const lines: string[] = [];
    for (let row = from; row < buffer.length; row++) lines.push(buffer.getLine(row)!.translateToString(true));
    while (lines.length && !lines.at(-1)) lines.pop();
    return lines;
  }
  viewport() { return this.lines(this.terminal.buffer.active.baseY); }
}

export function headlessSource(link: HcLink) {
  const screens = new Map<string, HeadlessScreen>();
  let attaches = 0;
  const source: PaneSource = {
    screen: pane => {
      const screen = new HeadlessScreen(pane);
      screens.set(pane.target.paneId, screen);
      return screen;
    },
    attach: (target, cols, rows, history, events) => {
      attaches++;
      return link.attach({ terminal: target.hcTerminalId, paneId: target.paneId, cols, rows, history }, events);
    },
  };
  return { source, screen: (paneId: string) => screens.get(paneId)!, attaches: () => attaches };
}
