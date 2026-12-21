import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import { userInput } from "./terminal-input";
import type { PaneScreen, PaneTerminal } from "./terminal-pool";
import { HISTORY_LINES } from "./terminal-tiers";

export interface ScreenHandlers { focused(): void; blurred(): void }

export class XtermScreen implements PaneScreen {
  readonly element = document.createElement("div");
  readonly terminal = new Terminal({
    cols: 80, rows: 24, scrollback: HISTORY_LINES, allowProposedApi: true, fontSize: 13,
    fontFamily: '"JetBrains Mono", "SF Mono", Menlo, Monaco, "Cascadia Mono", Consolas, monospace', theme: { background: "#070707", foreground: "#d4d4d4", cursor: "#f0f0f0" },
  });
  private fit = new FitAddon();
  private webgl?: WebglAddon;
  private accelerated = false;
  private handlers?: ScreenHandlers;
  private observer = new ResizeObserver(() => this.measure());

  constructor(private pane: PaneTerminal) {
    this.element.className = "pane-terminal";
    this.terminal.loadAddon(this.fit);
    userInput(this.terminal, bytes => pane.type(bytes));
  }

  mount(container: HTMLElement, handlers: ScreenHandlers) {
    this.handlers = handlers;
    container.appendChild(this.element);
    if (!this.terminal.element) {
      this.terminal.open(this.element);
      this.terminal.textarea?.addEventListener("focus", () => this.handlers?.focused());
      this.terminal.textarea?.addEventListener("blur", () => this.handlers?.blurred());
    }
    this.observer.observe(container);
    this.pane.setDisplayed(true);
    this.render();
    this.measure();
    return () => {
      if (this.element.parentElement !== container) return;
      this.observer.disconnect();
      this.pane.setDisplayed(false);
      this.render();
      this.element.remove();
    };
  }

  clear() {
    this.terminal.clear();
  }

  focus() {
    this.terminal.focus();
  }

  write(data: Uint8Array, parsed: () => void) {
    this.terminal.write(data, parsed);
  }

  resize(cols: number, rows: number) {
    if (this.terminal.cols !== cols || this.terminal.rows !== rows) this.terminal.resize(cols, rows);
  }

  accelerate(on: boolean) {
    this.accelerated = on;
    this.render();
  }

  dispose() {
    this.observer.disconnect();
    this.release();
    this.terminal.dispose();
    this.element.remove();
  }

  private measure() {
    if (!this.element.isConnected) return;
    const size = this.fit.proposeDimensions();
    if (size && size.cols > 0 && size.rows > 0) this.pane.fitted(size.cols, size.rows);
  }

  private render() {
    const on = this.accelerated && this.pane.displayed && this.element.isConnected;
    if (!on) return this.release();
    if (this.webgl) return;
    try {
      const addon = new WebglAddon();
      addon.onContextLoss(() => { if (this.webgl === addon) this.release(); });
      this.terminal.loadAddon(addon);
      this.webgl = addon;
    } catch (error) {
      console.warn(`Pane ${this.pane.target.paneId} WebGL unavailable, falling back to canvas renderer: ${String(error)}`);
    }
  }

  private release() {
    const addon = this.webgl;
    if (!addon) return;
    this.webgl = undefined;
    for (const canvas of this.element.querySelectorAll("canvas"))
      canvas.getContext("webgl2")?.getExtension("WEBGL_lose_context")?.loseContext();
    addon.dispose();
  }
}
