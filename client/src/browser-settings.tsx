import { useRef, useState } from "react";
import { useStore } from "zustand";
import { appearance } from "./appearance";
import { resolvedTheme } from "./appearance-api";
import { browserPreference } from "./browser-preference";
import { externalBrowserName, validBrowserPath, type ExternalBrowser } from "./browser-preference-api";
import { requiredPath, useFormValidation } from "./form-validation";
import { Icon } from "./icons";
import { isMacPlatform, shortcutLabels } from "./shortcut-keys";
import type { Notify } from "./toast-stack";

export function BrowserNavItem({ current, onSelect }: { current: boolean; onSelect(): void }) {
  const { mode, externalBrowser, installed, available } = useStore(browserPreference);
  const name = externalBrowserName(externalBrowser);
  const shortName = externalBrowser.kind === "detected" ? installed.find(app => app.id === externalBrowser.id)?.shortName
    : externalBrowser.kind === "system" ? "System" : name.length <= 10 ? name : "Custom";
  return <button type="button" className={current ? "settings-nav-item active" : "settings-nav-item"}
    aria-current={current ? "page" : undefined} onClick={onSelect}>
    <span className="settings-nav-left">
      <Icon name="globe" /><span className="settings-nav-label">Browser</span>
    </span>
    <span className="settings-nav-right" title={name}>
      {!available ? <span className="browser-missing">
        <span className="sr-only">{name} is unavailable. </span>Missing
      </span> : mode === "built-in" ? "Split pane" : shortName}
    </span>
  </button>;
}

const modes = [
  { mode: "external", icon: "arrow-up-right", title: "External browser", description: "Open links in the desktop browser selected below." },
  { mode: "built-in", icon: "globe", title: "Troupe split pane", description: "Open HTTP and HTTPS links beside Chat without leaving Troupe." },
] as const;

function ActiveBadge() {
  return <span className="badge badge-green"><Icon name="check" size={14} />Active</span>;
}

function BrowserPreview({ split }: { split: boolean }) {
  const theme = useStore(appearance, resolvedTheme);
  return <span className="appearance-art" aria-hidden="true">
    <span className="appearance-mini browser-mini" data-preview={theme} data-split={split}>
      <span><i /><i /><i /></span>
      <span><i /><i /><i /></span>
      <span className="browser-mini-window"><i /><i /><i /></span>
    </span>
  </span>;
}

function CustomEditor({ initial, mac, onNotify }: { initial: string; mac: boolean; onNotify: Notify }) {
  const [path, setPath] = useState(initial);
  const [unavailable, setUnavailable] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const picker = useRef(0);
  const syntax = requiredPath(path, "Enter an application path.")
    ?? (!validBrowserPath(path) ? "Enter an absolute application path." : undefined);
  const message = mac ? "Choose an installed .app bundle." : "Choose an existing executable file.";
  const validation = useFormValidation({ path: syntax ?? (unavailable ? message : undefined) });
  const field = validation.field("path");
  function edit(value: string) {
    picker.current++;
    setPath(value);
    setUnavailable(false);
  }
  async function choose() {
    const request = ++picker.current;
    try {
      const value = await browserPreference.pickCustomApp?.();
      if (request !== picker.current || !input.current || value == null) return;
      edit(value);
      setUnavailable(!browserPreference.checkPath(value));
      validation.touch("path");
    } catch {
      if (input.current && request === picker.current) onNotify("Unable to open the application picker.", "error");
    }
  }
  return <form className="browser-editor field" onSubmit={event => {
    event.preventDefault();
    if (syntax) {
      validation.validate(event.currentTarget);
      return;
    }
    const valid = browserPreference.checkPath(path);
    setUnavailable(!valid);
    if (!valid) {
      validation.touch("path");
      input.current?.focus();
      return;
    }
    picker.current++;
    browserPreference.update({ externalBrowser: { kind: "custom", path } }, onNotify);
  }}>
    <div className="browser-editor-row">
      <input ref={input} type="text" className="input mono" aria-label="Custom browser path" value={path}
        placeholder={mac ? "/Applications/Browser.app" : "/usr/bin/browser"} spellCheck={false}
        {...field} onChange={event => edit(event.currentTarget.value)} onBlur={() => {
          field.onBlur();
          setUnavailable(!syntax && !browserPreference.checkPath(path));
        }} />
      <button type="button" className="btn btn-sm" disabled={!browserPreference.pickCustomApp} onClick={() => void choose()}>
        <Icon name="folder" size={14} />Choose app…
      </button>
      <button type="submit" className="btn btn-sm btn-primary">Apply</button>
    </div>
    {validation.error("path")
      ? <span className="field-error" id={validation.errorId("path")}>{validation.error("path")}</span>
      : <span className="settings-xs-copy">Choose {mac ? "an .app bundle" : "an executable file"} and select Apply to use it on this device.</span>}
  </form>;
}

export function BrowserSettings({ mac = isMacPlatform(), onNotify, onOpenCommandPalette }: {
  mac?: boolean; onNotify: Notify; onOpenCommandPalette?(): void;
}) {
  const { mode, installed, systemName, externalBrowser, available, scanning } = useStore(browserPreference);
  const [editing, setEditing] = useState(false);
  const custom = externalBrowser.kind === "custom";
  const split = mode === "built-in";
  const name = externalBrowserName(externalBrowser);
  const shortcut = shortcutLabels(mac).command + "K";
  const title = split ? "External fallback browser" : "External browser";
  const rescan = <button type="button" className="btn btn-xs" disabled={scanning}
    onClick={() => void browserPreference.rescan(onNotify)}>
    <Icon name="refresh" size={14} />{scanning ? "Scanning…" : "Rescan"}
  </button>;
  async function testLink() {
    const result = await browserPreference.openExternal("https://example.com/");
    if (result.ok && !result.usedFallback) onNotify("Test link opened in " + (available ? name : "System default") + ".", "success");
  }
  function choose(browser: ExternalBrowser) {
    if (browser.kind === "custom") setEditing(true);
    else if (browserPreference.update({ externalBrowser: browser }, onNotify)) setEditing(false);
  }
  function row(browser: ExternalBrowser, label: string, detail: string, badge?: string) {
    const selected = browser.kind === externalBrowser.kind &&
      (browser.kind !== "detected" || (externalBrowser.kind === "detected" && browser.id === externalBrowser.id));
    const checked = editing ? browser.kind === "custom" : selected;
    const missing = selected && !available;
    const icon = browser.kind === "system" ? "monitor" : browser.kind === "custom" ? "folder" : "globe";
    return <label key={browser.kind === "detected" ? browser.id : browser.kind} className="settings-row browser-option">
      <input type="radio" name="external-browser" aria-label={label} checked={checked}
        onChange={() => selected ? setEditing(false) : choose(browser)} />
      <Icon name={icon} />
      <span className="row-copy">
        <span className="browser-name"><strong>{label}</strong>
          {missing ? <span className="badge badge-amber">Not found</span> : badge && <span className="badge">{badge}</span>}
        </span>
        <span className={detail.startsWith("/") ? "settings-xs-copy mono" : "settings-xs-copy"}>{detail}</span>
      </span>
      {selected && available && <ActiveBadge />}
    </label>;
  }
  return <>
    <section className="settings-surface-card appearance-card" aria-label="Link Opening">
      <div className="settings-card-head">
        <div className="settings-card-head-left"><Icon name="link" /><strong>Link Opening</strong><span className="badge">Local preference</span></div>
        <span className="mono settings-xs-copy">{split ? "Troupe split pane" : available ? name : "System default"}</span>
      </div>
      <div className="settings-card-body">
        <div className="appearance-cards browser-modes" role="group" aria-label="Where to open links">
          {modes.map(option => <button key={option.mode} type="button" aria-label={option.title}
            aria-pressed={mode === option.mode} onClick={() => browserPreference.update({ mode: option.mode }, onNotify)}>
            <BrowserPreview split={option.mode === "built-in"} />
            <span className="appearance-line">
              <strong><Icon name={option.icon} size={14} />{option.title}</strong>
              {mode === option.mode && <ActiveBadge />}
            </span>
            <span className="settings-xs-copy">{option.description}</span>
          </button>)}
        </div>
      </div>
    </section>
    <section className="settings-surface-card appearance-card" aria-label={title}>
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <Icon name="globe" /><strong>{title}</strong>
          {split && <span className="badge">Used for <Icon name="arrow-up-right" size={14} label="external links" /> &amp; mailto:</span>}
        </div>
        <div className="settings-card-head-right">{rescan}
          <button type="button" className="btn btn-xs" onClick={() => void testLink()}>
            <Icon name="arrow-up-right" size={14} />Test link
          </button>
        </div>
      </div>
      {!available && <div role="alert" className="settings-row browser-warning">
        <Icon name="warning" />
        <div className="row-copy">
          <strong>{name} is unavailable on this device</strong>
          <div>Links will open in the system default browser until you choose another browser or reinstall it.</div>
        </div>
        <div className="settings-card-head-right">
          <button type="button" className="btn btn-xs" onClick={() => choose({ kind: "system" })}>Reset to System default</button>
          {rescan}
        </div>
      </div>}
      <div role="radiogroup" aria-label="Browser selection">
        {row({ kind: "system" }, "System default", "Follow your device’s default browser.", systemName && "Currently " + systemName)}
        {installed.map(app => row({ kind: "detected", id: app.id }, app.name, app.path))}
        {!available && externalBrowser.kind === "detected" && row(externalBrowser, name, "Rescan after reinstalling this application.")}
        {row({ kind: "custom", path: "" }, "Custom application…", custom ? externalBrowser.path : "Choose a browser on this device.", custom ? name : undefined)}
      </div>
      {(editing || custom) && <CustomEditor initial={custom ? externalBrowser.path : ""} mac={mac} onNotify={onNotify} />}
      <div className="settings-row browser-shortcuts">
        <div className="row-copy">
          <div className="row-title">Link shortcuts</div>
          <div className="settings-xs-copy">
            Applies to Manager replies, Role reports, prompts and Markdown previews. Email links always use the system handler.
            {" "}Hold <code className="mono">{mac ? "Option" : "Alt"}</code> while clicking to switch once, or right-click for more options.
            {" "}Press <code className="mono">{shortcut}</code> and type <code className="mono">browser</code> to switch from anywhere.
          </div>
        </div>
        {onOpenCommandPalette && <button type="button" className="btn btn-xs" onClick={onOpenCommandPalette}>Open {shortcut}</button>}
      </div>
    </section>
  </>;
}
