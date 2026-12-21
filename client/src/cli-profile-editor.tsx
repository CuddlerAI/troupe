import { useId, useRef, useState } from "react";
import { flushSync } from "react-dom";
import {
  formatFlags, groupLabel, launchCommand, profileDiff, profileTier, setCodexProfile, tokenizeFlags, validateFlags, variantConfigs,
  type LaunchConfig, type ProfileModel, type Tier,
} from "./cli-flags";
import type { ControlClient } from "./control-client";
import { requiredText, useFormValidation } from "./form-validation";
import type { Cli, CliHealth, CliProfile, ControlInfo } from "./generated/contract";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";
import { agyTierOrder, cliDisplayName, type ModelVerification } from "./model-spec";

export interface ProfileDraft {
  controlInfo: ControlInfo | undefined;
  machineId: string;
  cli: Cli;
  entry: ProfileModel;
  models: ProfileModel[];
  profiles: CliProfile[];
}

function modelValue(entry: ProfileModel) {
  return entry.suffixTiers ? entry.model + "-" + entry.tiers[0] : entry.model;
}

function levelsFor(cli: Cli, entry: ProfileModel, profiles: CliProfile[]): Tier[] {
  const supported = entry.tiers.filter(tier => tier !== null);
  const options = supported.length ? supported : cli === "codex" ? agyTierOrder : cli === "claude" ? ["medium", "high", "max"] : [];
  const levels = new Set<Tier>(entry.suffixTiers ? [] : [null]);
  for (const level of options) levels.add(level);
  for (const profile of profiles) levels.add(profileTier(entry, profile));
  return [...levels];
}

function initialLevel(levels: Tier[]) {
  return levels.includes("high") ? "high" : levels.find(level => level !== null) ?? null;
}

function LevelButtons({ levels, selected, disabled, onToggle, defaultText = "default" }: {
  levels: Tier[];
  selected: Tier[];
  disabled?: boolean;
  onToggle(tier: Tier): void;
  defaultText?: string;
}) {
  return levels.map(level => <button key={level ?? ""} type="button" disabled={disabled}
    className={level === null ? "model-tier default-tier" : "model-tier"} title={level ?? defaultText}
    aria-pressed={selected.includes(level)} onClick={() => onToggle(level)}>{level ?? defaultText}</button>);
}

function previewRank(level: Tier) {
  if (level === null) return -1;
  const rank = agyTierOrder.indexOf(level);
  return rank < 0 ? agyTierOrder.length : rank;
}

function CommandPreview({ choices, preferred }: { choices: { tier: Tier; config: LaunchConfig }[]; preferred?: Tier }) {
  const [preview, setPreview] = useState(preferred);
  const levels = [...new Set(choices.map(item => item.tier))].sort((a, b) => previewRank(a) - previewRank(b));
  const { config, tier } = choices.find(item => item.tier === preview) ?? choices[0];
  const parts = launchCommand(config);
  const command = parts.map(part => part.text).join(" ");
  const [copied, setCopied] = useState("");
  const [failed, setFailed] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(command);
      setFailed("");
    } catch {
      setFailed(command);
    }
  }
  return <div className="command-preview">
    <div className="command-head">
      <div className="command-legend">
        <strong>Effective launch command</strong>
        <span className="arg-user">User flags</span>
        <span className="arg-model">Model &amp; tier</span>
        <span className="arg-runtime">Troupe runtime</span>
      </div>
      <button type="button" className="btn btn-xs btn-ghost" onClick={() => void copy()}>
        <Icon name="copy" size={14} />{copied === command && failed !== command ? "Copied" : "Copy"}
      </button>
    </div>
    <div className="command-context">
      {levels.length > 1 && <div className="model-tiers" role="group" aria-label="Preview thinking level">
        <LevelButtons levels={levels} selected={[tier]} onToggle={setPreview} />
      </div>}
      <span>New writable Pane · Troupe fills in paths and instructions at launch.</span>
    </div>
    <pre>{parts.map((part, i) => <span key={i} className={"arg-" + part.kind}>{i > 0 && " "}{part.text}</span>)}</pre>
    {failed === command && <p className="field-error" role="alert">Clipboard unavailable. Select the command to copy it manually.</p>}
  </div>;
}

export function ProfileVariant({ entry, profiles, label, verified, busy, testing, online, onEdit, onToggle, onTest, onRemove }: {
  entry: ProfileModel;
  profiles: CliProfile[];
  label: string;
  verified?: ModelVerification;
  busy: boolean;
  testing: boolean;
  online: boolean;
  onEdit(): void;
  onToggle(tier: Tier): void;
  onTest(): void;
  onRemove(): void;
}) {
  const [expanded, setExpanded] = useState(false);
  const { config } = profiles[0];
  const flags = formatFlags(config.flags);
  const levels = levelsFor(config.cli, entry, profiles);
  const choices = profiles.map(profile => ({ tier: profileTier(entry, profile), config: profile.config }));
  return <div className="variant-subrow">
    <div className="variant-details">
      <Icon name="corner-down-right" size={14} />
      <button type="button" className="flag-chip" title={flags} aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}>{flags}</button>
      {label && <span className="variant-name" title={label}>{label}</span>}
    </div>
    {levels.some(level => level !== null) && <div className="model-tiers" role="group" aria-label={`${entry.model} ${flags} thinking levels`}>
      <LevelButtons levels={levels} selected={choices.map(item => item.tier)} disabled={busy} onToggle={onToggle} />
    </div>}
    <div className="model-row-right">
      {verified && (verified.ok
        ? <span className="verify-ok" title={verified.detail ?? "Verified"}><Icon name="check" size={14} label="Verified" /> {verified.latencyMs}ms</span>
        : <span className="verify-fail" title={verified.detail ?? "Failed"}><Icon name="close" size={14} label="Verification failed" /> {verified.detail ?? "Failed"}</span>)}
      <button type="button" className="btn btn-ghost btn-xs" disabled={busy} onClick={onEdit}><Icon name="edit" size={14} />Edit</button>
      <button type="button" className="btn btn-xs" disabled={busy || !online} onClick={onTest}>
        {testing ? "Testing..." : verified?.ok ? "Retest" : "Test"}
      </button>
      <button type="button" className="btn btn-ghost btn-xs" aria-label={`Remove ${label || flags}`} disabled={busy} onClick={onRemove}>
        <Icon name="trash" size={14} />
      </button>
    </div>
    {expanded && <CommandPreview choices={choices} />}
  </div>;
}

export function CliProfileEditor({ client, draft, machineName, health, onClose }: {
  client: ControlClient;
  draft: ProfileDraft;
  machineName: string;
  health?: CliHealth;
  onClose(): void;
}) {
  const { machineId, cli, profiles, models } = draft;
  const editing = profiles.length > 0;
  const presets = cli === "codex" ? health?.profiles ?? [] : [];
  const [entry, setEntry] = useState(draft.entry);
  const [custom, setCustom] = useState(!models.includes(draft.entry));
  const original = useRef(profiles.map(profile => ({ id: profile.id, tier: profileTier(draft.entry, profile) })));
  function availableLevels(model: ProfileModel) {
    return levelsFor(cli, model, model === draft.entry || cli !== "agy" ? profiles : []);
  }
  const levels = availableLevels(entry);
  const [selected, setSelected] = useState<Tier[]>(() => editing ? [...new Set(original.current.map(item => item.tier))] : [initialLevel(levels)]);
  const explicit = levels.filter(level => level !== null);
  const allOn = explicit.every(level => selected.includes(level));
  const [raw, setRaw] = useState(() => formatFlags(profiles[0]?.config.flags ?? []));
  const [name, setName] = useState(() => groupLabel(machineName, draft.entry, profiles));
  const [submitted, setSubmitted] = useState(false);
  const [failure, setFailure] = useState("");
  const pending = useRef(false);
  const [saving, setSaving] = useState(false);
  const editor = useRef<HTMLFormElement>(null);
  const summary = useRef<HTMLDivElement>(null);
  const id = useId();
  const parsed = tokenizeFlags(raw);
  const validation = validateFlags(cli, parsed.tokens);
  const errors = {
    model: requiredText(entry.model, "Enter a model ID."),
    levels: selected.length ? undefined : "Select at least one thinking level.",
    flags: parsed.error ?? validation.error ?? (parsed.tokens.length ? undefined : "Enter at least one launch flag."),
  };
  const form = useFormValidation(errors);
  const choices = variantConfigs(machineName, { ...entry, model: entry.model.trim() }, { cli, machineId, flags: parsed.tokens }, selected, name);
  const fields = ["model", "levels", "flags"] as const;
  function changeModel(next: ProfileModel) {
    if (next === entry) return;
    setEntry(next);
    const available = availableLevels(next);
    const retained = selected.filter(level => available.includes(level));
    setSelected(retained.length ? retained : [initialLevel(available)]);
    form.touch("model");
  }
  function selectLevels(next: Tier[]) {
    setFailure("");
    setSelected(next);
    form.touch("levels");
  }
  const modelField = { ...form.field("model"), className: "input mono", id: id + "-model", title: entry.model };
  function changeFlags(value: string) {
    setFailure("");
    setRaw(value);
    form.touch("flags");
  }

  function showSummary(message = "") {
    flushSync(() => {
      fields.forEach(form.touch);
      setFailure(message);
      setSubmitted(true);
    });
    summary.current?.focus();
  }

  function dismiss() {
    if (!pending.current) onClose();
  }

  function current() {
    return editor.current !== null && client.store.getState().controlInfo === draft.controlInfo;
  }

  async function submit() {
    if (pending.current || !current()) return;
    if (fields.some(key => errors[key])) return showSummary();
    pending.current = true;
    setSaving(true);
    let completed = 0;
    try {
      const existing = await client.call("cliProfile.list", {});
      if (!current()) return;
      const plan = profileDiff(existing, original.current, choices);
      for (const update of plan.updates) {
        await client.call("cliProfile.update", update);
        if (!current()) return;
        completed++;
      }
      for (const { tier, config } of plan.creates) {
        const created = await client.call("cliProfile.create", config);
        if (!current()) return;
        if (editing) original.current.push({ id: created.id, tier });
        completed++;
      }
      for (const id of plan.deletes) {
        await client.call("cliProfile.delete", { id });
        if (!current()) return;
        completed++;
      }
      onClose();
    } catch (err) {
      if (!current()) return;
      pending.current = false;
      setSaving(false);
      const reason = err instanceof Error ? err.message : String(err);
      showSummary(completed ? `Saved ${completed} change${completed === 1 ? "" : "s"} before the error. Review and retry. ${reason}` : reason);
    }
  }

  const title = editing ? "Edit CLI Profile" : "Add CLI Profile with flags";
  return <ModalDialog className="cli-profile-editor" aria-label={title} initialFocus="[data-validation-field=flags]"
    onDismiss={dismiss} dismissOnBackdrop>
    <div className="modal-head">
      <div><strong>{title}</strong><div className="dim-copy">{machineName} · {cliDisplayName(cli)}</div></div>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={dismiss} disabled={saving}>
        <Icon name="close" size={14} />
      </button>
    </div>
    <form ref={editor} id={id} className="modal-body" inert={saving} noValidate onChange={() => setFailure("")}
      onSubmit={event => { event.preventDefault(); void submit(); }}>
      {submitted && (failure || fields.some(key => errors[key])) && <div ref={summary} role="alert" tabIndex={-1} className="profile-errors">
        <strong>Cannot save this CLI Profile</strong>
        {failure && <div>{failure}</div>}
        {fields.map(key => errors[key] && <a key={key} href={"#" + id + "-" + key} onClick={event => {
          event.preventDefault();
          document.getElementById(id + "-" + key)?.focus();
        }}>{errors[key]}</a>)}
      </div>}
      <div className="grid-2">
        <div className="field">
          <div className="field-label">
            <label htmlFor={modelField.id}>Model</label>
            {models.length > 0 && <button type="button" className="btn btn-ghost btn-xs" onClick={() => {
              if (!custom && entry.suffixTiers) changeModel({ model: entry.model, suffixTiers: false, tiers: [] });
              else if (custom && !models.includes(entry)) changeModel(models[0]);
              setFailure("");
              setCustom(!custom);
            }}>{custom ? "Pick discovered" : "Custom ID"}</button>}
          </div>
          {custom ? <input {...modelField} value={entry.model} placeholder="Enter a model ID" onChange={event => {
            const model = event.currentTarget.value;
            changeModel(models.find(item => item.model === model && !item.suffixTiers) ?? { model, suffixTiers: false, tiers: [] });
          }} /> : <select {...modelField} value={modelValue(entry)} onChange={event => changeModel(models[event.currentTarget.selectedIndex])}>
            {models.map(item => <option key={modelValue(item)} value={modelValue(item)}>{item.model}{item.suffixTiers ? " (by level)" : ""}</option>)}
          </select>}
          {form.error("model") && <p className="field-error" id={form.errorId("model")}>{form.error("model")}</p>}
        </div>
        <div className="field">
          <div className="field-label">
            <label htmlFor={id + "-name"}>Short label</label>
            <span className="field-label-aux">Optional</span>
          </div>
          <input id={id + "-name"} className="input" title={name} value={name} placeholder="Auto-generated"
            onChange={event => setName(event.currentTarget.value)} />
        </div>
      </div>
      {explicit.length > 0 && <div className="field">
        <div className="field-label">
          <span>Thinking levels</span>
          <span className="field-label-aux">{selected.length} selected</span>
          <button type="button" className="btn btn-ghost btn-xs" onClick={() => selectLevels(allOn ? [initialLevel(levels)] : explicit)}>
            {allOn ? "Reset" : "Select all"}
          </button>
        </div>
        <div {...form.target("levels")} id={id + "-levels"} tabIndex={-1} className="model-tiers" role="group" aria-label="Thinking levels">
          <LevelButtons levels={levels} selected={selected} defaultText={cli === "codex" ? "profile default" : "CLI default"}
            onToggle={level => selectLevels(selected.includes(level) ? selected.filter(item => item !== level) : [...selected, level])} />
        </div>
        {form.error("levels") && <p className="field-error" id={form.errorId("levels")}>{form.error("levels")}</p>}
      </div>}
      {presets.length > 0 && <div className="field">
        <div className="field-label">
          <span>Codex profile</span>
          <span className="field-label-aux">Scanned from ~/.codex/*.config.toml on {machineName}</span>
        </div>
        <div className="profile-presets" role="group" aria-label="Codex profile">
          {["", ...presets].map(option => <button type="button" key={option} className="btn btn-xs mono"
            title={option ? `From ~/.codex/${option}.config.toml on ${machineName}` : "Remove the Codex profile flag"}
            disabled={!!parsed.error} aria-pressed={!parsed.error && !validation.error && (validation.profile ?? "") === option}
            onClick={() => changeFlags(formatFlags(setCodexProfile(parsed.tokens, option)))}>
            {option ? "-p " + option : "None"}
          </button>)}
        </div>
      </div>}
      <div className="field">
        <div className="field-label">
          <label htmlFor={id + "-flags"}>Launch flags</label>
          <span className="field-label-aux" id={id + "-hint"}>Separate arguments with spaces. Quote values with spaces.</span>
        </div>
        <input className="input mono" {...form.field("flags", id + "-hint")} id={id + "-flags"} value={raw}
          placeholder={cli === "codex" ? "e.g. -p my-profile --sandbox workspace-write" : "Enter launch flags"} onChange={event => changeFlags(event.currentTarget.value)} />
        {form.error("flags") && <p className="field-error" id={form.errorId("flags")}>{form.error("flags")}</p>}
        {validation.profile && <div className="profile-notice">
          <Icon name="warning" size={14} />
          <span>After <code>-p {validation.profile}</code>, Troupe overrides the model with <code>-m</code> and the tier with
            {" "}<code>-c model_reasoning_effort</code> if selected. Repository and hook trust are written to
            {" "}<code>{validation.profile}.config.toml</code>.</span>
        </div>}
      </div>
      {!fields.some(key => errors[key]) && <CommandPreview key={JSON.stringify(selected)} choices={choices} preferred={selected.at(-1)} />}
    </form>
    <div className="modal-foot">
      <span className="dim-copy" aria-live="polite">Will save {selected.length} CLI Profile{selected.length === 1 ? "" : "s"}</span>
      <button type="button" className="btn" onClick={dismiss} disabled={saving}>Cancel</button>
      <button type="submit" form={id} className="btn btn-primary" disabled={saving}>
        {saving ? "Saving..." : `${editing ? "Save changes" : "Add"} (${selected.length})`}
      </button>
    </div>
  </ModalDialog>;
}
