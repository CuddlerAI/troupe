import { useStore } from "zustand";
import { appearance } from "./appearance";
import { resolvedTheme, type Appearance, type Theme } from "./appearance-api";
import { Icon } from "./icons";
import { isMacPlatform, shortcutLabels } from "./shortcut-keys";

const modes = ["light", "dark", "auto"] as const;
const icons = { light: "sun", dark: "moon", auto: "monitor" } as const;
const labels = { light: "Light", dark: "Dark", auto: "Auto" };

const surfaces = [
  { value: "dark-island", title: "Keep dark", description: "Keep terminals and the PCB dark in a light window." },
  { value: "match-theme", title: "Match theme", description: "Use light terminals and a daylight PCB blueprint." },
] as const;

export function AppearanceNavItem({ current, onSelect }: { current: boolean; onSelect(): void }) {
  const preference = useStore(appearance, state => state.preference);
  return <button type="button" className={current ? "settings-nav-item active" : "settings-nav-item"}
    aria-current={current ? "page" : undefined} onClick={onSelect}>
    <span className="settings-nav-left">
      <Icon name={icons[preference]} size={16} /><span className="settings-nav-label">Appearance</span>
    </span>
    <span className="settings-nav-right">{labels[preference]}</span>
  </button>;
}

function Miniature({ mode }: { mode: Appearance["preference"] }) {
  function layer(theme: Theme) {
    return <span className="appearance-mini" data-preview={theme}>
      <span><i /><i /><i /></span>
      <span><i /><i /><i /></span>
    </span>;
  }
  return <span className="appearance-art" aria-hidden="true">
    {mode !== "dark" && layer("light")}
    {mode !== "light" && layer("dark")}
  </span>;
}

export function AppearancePage({ mac = isMacPlatform(), onOpenCommandPalette }: {
  mac?: boolean;
  onOpenCommandPalette?(): void;
}) {
  const shortcut = shortcutLabels(mac).command + "K";
  const state = useStore(appearance);
  const descriptions = {
    light: "Swiss neutral daylight canvas",
    dark: "Troupe neutral charcoal baseline",
    auto: "Follow OS (" + labels[state.systemTheme] + " right now)",
  };
  return <>
    <section className="settings-surface-card appearance-card" aria-label="Theme mode">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <Icon name={icons[state.preference]} /><strong>Color Theme</strong><span className="badge">Local preference</span>
        </div>
        <span className="mono settings-xs-copy">{state.preference === "auto" ? "Following OS" : "Pinned"} · {labels[resolvedTheme(state)]}</span>
      </div>
      <div className="settings-card-body">
        <div className="appearance-cards" role="group" aria-label="Color theme">
          {modes.map(preference => <button type="button" key={preference} aria-label={labels[preference]}
            aria-pressed={state.preference === preference} onClick={() => appearance.update({ preference })}>
            <Miniature mode={preference} />
            <span className="appearance-line">
              <strong><Icon name={icons[preference]} size={14} /> {labels[preference]}</strong>
              {state.preference === preference && <span className="badge badge-green"><Icon name="check" size={14} /> Active</span>}
            </span>
            <span className="settings-xs-copy">{descriptions[preference]}</span>
          </button>)}
        </div>
      </div>
    </section>
    <section className="settings-surface-card appearance-card" aria-label="Light mode surfaces">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <Icon name="sliders" /><strong>Terminal &amp; PCB surface in Light mode</strong>
        </div>
        <span className="settings-xs-copy">Applies when window is Light</span>
      </div>
      <div className="settings-card-body">
        <div className="appearance-cards appearance-surfaces" role="group" aria-label="Terminal and PCB surface">
          {surfaces.map(({ value, title, description }) => <button type="button" key={value} aria-label={title}
            aria-pressed={state.terminalSurface === value} onClick={() => appearance.update({ terminalSurface: value })}>
            <span className="appearance-console mono" data-surface={value} aria-hidden="true">
              <span><Icon name="check" size={14} /> pass</span>
              <span>$ trp</span>
            </span>
            <span>
              <span className="appearance-line">
                <strong>{title}</strong>
                {state.terminalSurface === value && <span className="badge badge-green">Active</span>}
              </span>
              <span className="settings-xs-copy">{description}</span>
            </span>
          </button>)}
        </div>
      </div>
      <div className="settings-row">
        <div className="row-copy">
          <div className="row-title">Quick switch from anywhere</div>
          <div className="settings-xs-copy">
            Press <code className="mono">{shortcut}</code> and type <code className="mono">theme</code> to switch between Light, Dark, and Auto.
          </div>
        </div>
        {onOpenCommandPalette && <button type="button" className="btn btn-xs" onClick={onOpenCommandPalette}>Open {shortcut}</button>}
      </div>
    </section>
  </>;
}
