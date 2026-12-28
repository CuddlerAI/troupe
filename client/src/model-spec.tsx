import { useEffect, useId, useLayoutEffect, useRef, useState, type ComponentPropsWithRef, type Ref } from "react";
import { createPortal } from "react-dom";
import { formatFlags, profileDisplayName, shortLabel } from "./cli-flags";
import { Icon } from "./icons";
import { useEscapeHandler } from "./escape-stack";
import { useOverlayPresence } from "./overlay-guard";
import type { Cli, CliProfile, Connection, DirectoryKind, Machine, Snapshot } from "./generated/contract";
import { findMachine, machineLabel } from "./machine-label";

export interface ModelVerification {
  ok: boolean;
  latencyMs?: number;
  detail?: string | null;
}

export interface ModelOption {
  id: string;
  profileName?: string;
  flags: string[];
  flagsText: string;
  machineId: string | null;
  machineName: string;
  cli: Cli;
  fullModel: string;
  model: string;
  tier: string | null;
  connection?: Connection | "unregistered";
  canSleep?: boolean;
  lockReason?: string;
  unavailableReason?: string;
}

export interface ProfileMachine {
  triggerMachine?: string;
  triggerConnection?: ModelOption["connection"];
  showMachine?: boolean;
}

function machineConnection(machine: Machine | undefined, id: string, controlId: string | null) {
  return machine?.connection ?? (id === (controlId ?? "machine:control") ? "online" : "unregistered");
}

export function profileMachine(
  machines: Machine[],
  controlId: string | null,
  machineId: string,
  fallbackMachineId: string | undefined,
  options: ModelOption[],
): ProfileMachine {
  const current = findMachine(machines, machineId);
  const showMachine = current?.connection !== "online"
    || Boolean(fallbackMachineId && findMachine(machines, fallbackMachineId)?.id !== current.id)
    || machines.some(machine => machine.id !== current.id)
    || options.some(option => option.machineId && findMachine(machines, option.machineId)?.id !== current.id);
  return {
    triggerMachine: machineLabel(machines, controlId, machineId),
    triggerConnection: machineConnection(current, machineId, controlId),
    showMachine,
  };
}

export function cliDisplayName(cli: Cli): string {
  if (cli === "codex") return "Codex";
  if (cli === "agy") return "Antigravity";
  return "Claude Code";
}

export const agyTierOrder = ["low", "medium", "high", "xhigh", "max", "ultra"];

function splitAgyModel(model: string) {
  const split = model.lastIndexOf("-");
  const tier = model.slice(split + 1);
  if (split > 0 && agyTierOrder.includes(tier)) return { base: model.slice(0, split), tier };
}

export function agyVariants(machine: Machine) {
  const variants = new Map<string, { base: string; tier: string }>();
  const health = machine.cliHealth.find(item => item.cli === "agy" && item.login === "loggedIn");
  for (const { model, levels } of health?.models ?? []) {
    const variant = splitAgyModel(model);
    if (levels.length === 0 && variant) variants.set(model, variant);
  }
  return variants;
}

export function modelSpecKey(machineId: string, cli: Cli, model: string, tier?: string | null): string {
  return `${machineId}::${cli}::${model}::${tier ?? ""}`;
}

export function formatModelSpecText(machineName: string | null, model: string, tier?: string | null): string {
  return [machineName, model, tier].filter(Boolean).join(" · ");
}

export function formatModelOptionText(option: ModelOption): string {
  return [option.machineName, option.model, option.tier, option.flagsText, customProfileName(option)].filter(Boolean).join(" · ");
}

export function customProfileName(option: ModelOption): string | null {
  const name = option.profileName?.trim();
  if (!name) return null;
  const { machineName, model, fullModel, tier, cli, flags } = option;
  const automaticNames = [model, fullModel, formatModelSpecText(null, model, tier),
    formatModelSpecText(machineName, model, tier), formatModelSpecText(machineName, fullModel),
    formatModelSpecText(machineName, fullModel, tier)];
  if (flags.length) {
    automaticNames.push(profileDisplayName(machineName, { cli, model, reasoning: tier, flags }));
    if (fullModel !== model) automaticNames.push(
      profileDisplayName(machineName, { cli, model: fullModel, flags }),
      profileDisplayName(machineName, { cli, model: fullModel, reasoning: tier, flags }),
    );
  }
  if (automaticNames.some(candidate => candidate.toLowerCase() === name.toLowerCase())) return null;
  const label = flags.length ? shortLabel(name, tier) : name;
  return label === option.flagsText ? null : label;
}

export function profileToOption(
  profile: CliProfile,
  machines: Machine[],
  controlMachineId: string | null,
  fallbackMachineId?: string | null,
): ModelOption {
  const boundId = profile.config.machineId ?? fallbackMachineId ?? null;
  const machine = boundId ? findMachine(machines, boundId) : undefined;
  const machineName = boundId ? machineLabel(machines, controlMachineId, boundId) : "Any machine";
  const savedTier = profile.config.reasoning?.trim() || null;
  const suffixTier = savedTier && profile.config.cli === "agy" && machine && agyVariants(machine).has(profile.config.model);
  const tier = suffixTier ? null : savedTier;
  const variant = profile.config.cli === "agy" && !tier ? splitAgyModel(profile.config.model) : undefined;
  return {
    id: profile.id,
    profileName: profile.config.name,
    flags: profile.config.flags,
    flagsText: formatFlags(profile.config.flags),
    machineId: machine?.id ?? boundId,
    machineName,
    cli: profile.config.cli,
    fullModel: profile.config.model,
    model: variant?.base ?? profile.config.model,
    tier: variant?.tier ?? tier,
    connection: boundId ? machineConnection(machine, boundId, controlMachineId) : undefined,
    canSleep: machine?.config.canSleep,
  };
}

export function resolveProfileId(
  candidates: (string | undefined | null)[],
  profileIds: Set<string>,
): string {
  for (const id of candidates) {
    if (id && profileIds.has(id)) return id;
  }
  return "";
}

export function buildCliOrder(
  primary: string,
  existing: readonly string[] | undefined,
  profileIds: ReadonlySet<string>,
): [string, ...string[]] {
  const rest: string[] = [];
  const seen = new Set([primary]);
  for (const id of existing ?? []) {
    if (profileIds.has(id) && !seen.has(id)) {
      seen.add(id);
      rest.push(id);
    }
  }
  return [primary, ...rest].slice(0, 5) as [string, ...string[]];
}

export function cliUnavailable(machine: Machine | undefined, cli: Cli) {
  const status = machine?.cliHealth.find(health => health.cli === cli)?.versionStatus;
  if (status === "missing") return "This CLI is not installed on the source Machine.";
  if (status === "belowBaseline") return "Update this CLI on the source Machine before using it.";
}

export function buildModelOptions(
  snapshot: Pick<Snapshot, "cliProfiles" | "machines">,
  controlMachineId: string | null,
  fallbackMachineId?: string | null,
  directoryKind?: DirectoryKind | null,
): ModelOption[] {
  const options = snapshot.cliProfiles.map(profile =>
    profileToOption(profile, snapshot.machines, controlMachineId, fallbackMachineId));
  if (directoryKind !== "plain" || !fallbackMachineId) return options;
  const machine = findMachine(snapshot.machines, fallbackMachineId);
  const primary = machine?.id ?? fallbackMachineId;
  const source = machineLabel(snapshot.machines, controlMachineId, fallbackMachineId);
  for (const option of options) {
    if (option.machineId !== primary) option.lockReason = `Plain folder on ${source} cannot run on ${option.machineName}.`;
    else option.unavailableReason = cliUnavailable(machine, option.cli);
  }
  return options.sort((a, b) => Number(!!a.lockReason) - Number(!!b.lockReason));
}

export function closestModel(options: ModelOption[], currentId?: string | null) {
  const current = options.find(option => option.id === currentId);
  const available = options.filter(option => !option.lockReason && !option.unavailableReason && option.connection === "online");
  return available.find(option => option === current)
    ?? available.find(option => option.model === current?.model && option.tier === current.tier && option.cli === current.cli
      && option.flagsText === current.flagsText)
    ?? available.find(option => option.model === current?.model && option.tier === current.tier && option.cli === current.cli)
    ?? available.find(option => option.model === current?.model && option.tier === current.tier)
    ?? available.find(option => option.model === current?.model)
    ?? available[0];
}

export function FlagChip({ text }: { text?: string }) {
  return text ? <span className="flag-chip" title={text}>{text}</span> : null;
}

export function ModelSpec({
  machineName,
  model,
  tier,
  flagsText,
}: {
  flagsText?: string;
  machineName?: string | null;
  model: string;
  tier?: string | null;
}) {
  return <span className="model-spec">
    {machineName && <><span className="host-chip" title={machineName}>{machineName}</span><span className="model-sep">·</span></>}
    <span className="model-id" title={model}>{model}</span>
    {tier && <><span className="model-sep">·</span><span className="tier-chip">{tier}</span></>}
    <FlagChip text={flagsText} />
  </span>;
}

function MachineDot({ connection }: { connection: ModelOption["connection"] }) {
  return connection && <span className={`dot ${connection === "online" ? "dot-green" : connection === "connecting" ? "dot-amber" : "dot-dim"}`}
    role="img" title={connection} aria-label={connection} />;
}

function ModelName({ option }: { option: ModelOption }) {
  return <>
    <span className="model-id" title={option.model}>{option.model}</span>
    {option.tier && <span className="tier-chip">{option.tier}</span>}
    <FlagChip text={option.flagsText} />
  </>;
}

function ModelMetadata({ option, context }: { option: ModelOption; context: "trigger" | "group" | "profile" }) {
  const cli = cliDisplayName(option.cli);
  const meta = context === "trigger" ? `${cli} · ${option.machineName}`
    : [context === "profile" && option.machineName, cli, customProfileName(option)].filter(Boolean).join(" · ");
  return <span className={context === "profile" ? "combo-profile-meta" : "combo-model-secondary"}>
    <span className="combo-model-caption" title={meta}>{meta}</span>
    {option.canSleep && <span title="Can sleep"><Icon name="moon" size={14} label="Can sleep" /></span>}
  </span>;
}

function groupModels(options: ModelOption[], preferredMachineId?: string) {
  const groups = new Map<string | null, ModelOption[]>();
  if (preferredMachineId) groups.set(preferredMachineId, []);
  for (const option of options) {
    const group = groups.get(option.machineId);
    if (group) group.push(option);
    else groups.set(option.machineId, [option]);
  }
  return [...groups.values()].filter(group => group.length > 0);
}

export function ProfileModelSpec({
  profileId,
  profiles,
  machines,
  controlMachineId,
  fallbackMachineId,
}: {
  profileId?: string | null;
  profiles: CliProfile[];
  machines: Machine[];
  controlMachineId: string | null;
  fallbackMachineId?: string | null;
}) {
  if (!profileId) return <span className="model-spec"><span className="model-id">Unassigned</span></span>;
  const profile = profiles.find(item => item.id === profileId);
  if (!profile) {
    const machineName = fallbackMachineId ? machineLabel(machines, controlMachineId, fallbackMachineId) : null;
    return <ModelSpec machineName={machineName} model={profileId} />;
  }
  const option = profileToOption(profile, machines, controlMachineId, fallbackMachineId);
  return <ModelSpec machineName={option.machineName} model={option.model} tier={option.tier} flagsText={option.flagsText} />;
}

interface PopoverPlacement {
  left: number;
  width: number;
  top?: number;
  bottom?: number;
  listMaxHeight: number;
}

function measurePlacement(el: HTMLElement, align: "left" | "right", profile: boolean): PopoverPlacement {
  const rect = el.getBoundingClientRect();
  const vw = window.innerWidth || 1280;
  const vh = window.innerHeight || 800;
  const width = Math.min(Math.max(rect.width, profile ? 308 : 260), Math.max(180, vw - 16));
  const anchor = align === "right" ? rect.right - width : rect.left;
  const left = Math.min(Math.max(8, anchor), Math.max(8, vw - width - 8));
  const below = vh - rect.bottom - 12;
  const above = rect.top - 12;
  const openBelow = below >= 220 || below >= above;
  const listMaxHeight = Math.max(80, Math.min(profile ? 320 : 260, openBelow ? below : above) - 42);
  return openBelow
    ? { left, width, top: rect.bottom + 4, listMaxHeight }
    : { left, width, bottom: Math.max(8, vh - rect.top + 4), listMaxHeight };
}

function ProfileTrigger({ selected, triggerMachine, triggerConnection, showMachine, placeholder }: ProfileMachine & {
  selected?: ModelOption;
  placeholder: string;
}) {
  if (!selected) {
    const fallback = triggerMachine || placeholder;
    return <span className="machine-name" title={fallback}>{fallback}</span>;
  }
  const machine = triggerMachine || selected.machineName;
  const connection = triggerConnection ?? selected.connection;
  const title = [machine, cliDisplayName(selected.cli), customProfileName(selected), selected.model, selected.tier, selected.flagsText].filter(Boolean).join(" · ");
  return <span className="profile-trigger" title={title}>
    {connection && connection !== "online" && <MachineDot connection={connection} />}
    <ModelName option={selected} />
    {showMachine && machine && <span className="profile-trigger-machine" data-machine={machine}>
      <span className="profile-machine-label">
        <span className="model-sep" aria-hidden="true">·</span>
        <span className="machine-name">{machine}</span>
      </span>
    </span>}
  </span>;
}

export function filterModelOptions(options: ModelOption[], query: string) {
  const q = query.trim().toLowerCase();
  return q ? options.filter(item => [item.profileName, item.machineName, item.cli, item.model, item.tier, item.fullModel,
    q.startsWith("-") ? "" : item.id, cliDisplayName(item.cli), item.flagsText].join(" ").toLowerCase().includes(q)) : options;
}

function ComboButton({ flagsText, ...props }: ComponentPropsWithRef<"button"> & { flagsText?: string }) {
  const id = useId();
  const tip = useRef<HTMLDivElement>(null);
  const [anchor, setAnchor] = useState<HTMLButtonElement | null>(null);
  useLayoutEffect(() => {
    const el = tip.current;
    if (!anchor || !el) return;
    const place = () => {
      const rect = anchor.getBoundingClientRect();
      const above = rect.top - 12;
      const below = window.innerHeight - rect.bottom - 12;
      el.style.maxHeight = Math.max(above, below) + "px";
      el.style.left = Math.max(8, Math.min(rect.left, window.innerWidth - el.offsetWidth - 8)) + "px";
      el.style.top = (el.offsetHeight <= below || below >= above ? rect.bottom + 4 : rect.top - el.offsetHeight - 4) + "px";
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [anchor, flagsText]);
  return <>
    <button {...props} aria-describedby={anchor ? id : undefined} onFocus={event => {
      const button = event.currentTarget;
      const chip = button.querySelector(".flag-chip");
      if (chip && chip.scrollWidth > chip.clientWidth && button.matches(":focus-visible")) setAnchor(button);
    }} onBlur={() => setAnchor(null)} onKeyDown={event => {
      const el = tip.current;
      if (!el || el.scrollHeight <= el.clientHeight || (event.key !== "PageDown" && event.key !== "PageUp")) return;
      event.preventDefault();
      el.scrollTop += (event.key === "PageDown" ? 1 : -1) * (el.clientHeight - 16);
    }} />
    {anchor && flagsText && createPortal(
      <div ref={tip} id={id} role="tooltip" className="combo-flags-tooltip">{flagsText}</div>,
      anchor.closest("dialog[open]") ?? document.body,
    )}
  </>;
}

export function ModelCombobox({
  value,
  options,
  onChange,
  compact = false,
  align = "left",
  disabled = false,
  ariaLabel = "Select model",
  triggerRef,
  profile = false,
  preferredMachineId,
  caret = "caret-down",
  triggerMachine,
  triggerConnection,
  showMachine,
  returnToAuto,
  placeholder = "No models enabled",
}: ProfileMachine & {
  value: string;
  options: ModelOption[];
  onChange(id: string): void;
  compact?: boolean;
  align?: "left" | "right";
  disabled?: boolean;
  ariaLabel?: string;
  triggerRef?: Ref<HTMLButtonElement>;
  profile?: boolean;
  preferredMachineId?: string;
  caret?: "caret-down" | "chevron-down";
  returnToAuto?: () => void;
  placeholder?: string;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [rejected, setRejected] = useState<string>();
  const [placement, setPlacement] = useState<PopoverPlacement | null>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);

  useLayoutEffect(() => {
    if (!open || !wrap.current) return;
    if (disabled) {
      setOpen(false);
      setQuery("");
      return;
    }
    const sync = () => {
      if (wrap.current) setPlacement(measurePlacement(wrap.current, align, profile));
    };
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && popover.current?.contains(event.target)) return;
      sync();
    };
    sync();
    window.addEventListener("resize", sync);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("resize", sync);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open, disabled, align, profile]);

  useEscapeHandler(open, () => {
    setOpen(false);
    setQuery("");
  });
  useOverlayPresence(open);

  useEffect(() => {
    if (!open) return;
    search.current?.focus();
    const onDown = (event: PointerEvent) => {
      const target = event.target;
      if (target instanceof window.Node && (wrap.current?.contains(target) || popover.current?.contains(target))) return;
      setOpen(false);
      setQuery("");
    };
    document.addEventListener("pointerdown", onDown);
    return () => {
      document.removeEventListener("pointerdown", onDown);
    };
  }, [open]);

  const selected = options.find(item => item.id === value);
  const filtered = filterModelOptions(options, query);

  function renderOption(item: ModelOption) {
    return <ComboButton
      flagsText={item.flagsText}
      key={item.id}
      type="button"
      role="option"
      aria-selected={item.id === value}
      aria-disabled={item.lockReason ? true : undefined}
      disabled={!!item.unavailableReason}
      aria-description={item.lockReason ?? item.unavailableReason}
      title={item.lockReason ?? item.unavailableReason}
      className={`combo-item${profile ? " combo-item-profile" : ""}${item.id === value ? " selected" : ""}`}
      onClick={() => {
        if (item.lockReason) {
          setRejected(item.lockReason);
          return;
        }
        onChange(item.id);
        setOpen(false);
        setQuery("");
      }}
    >
      {profile ? <span className="combo-profile-main">
        <MachineDot connection={item.connection} />
        <ModelMetadata option={item} context="profile" />
        <span className="combo-profile-model"><ModelName option={item} /></span>
      </span> : <span className="combo-item-main">
        <span className="combo-model-primary"><ModelName option={item} /></span>
        <ModelMetadata option={item} context="group" />
      </span>}
      <span className="combo-item-meta">
        {item.lockReason ? <Icon name="lock" size={14} /> : item.id === value && <Icon name="check" size={14} className="combo-selected-check" />}
      </span>
    </ComboButton>;
  }

  const popoverNode = open && <div
    ref={popover}
    className={profile ? "combo-popover combo-popover-profile" : "combo-popover"}
    role="listbox"
    aria-label={ariaLabel}
    style={placement ? {
      left: `${placement.left}px`,
      width: `${placement.width}px`,
      top: placement.top !== undefined ? `${placement.top}px` : undefined,
      bottom: placement.bottom !== undefined ? `${placement.bottom}px` : undefined,
    } : undefined}
  >
    <input
      ref={search}
      className="combo-search"
      value={query}
      placeholder="Search machine, model, tier or flags..."
      aria-label="Search models"
      onChange={event => { setRejected(undefined); setQuery(event.currentTarget.value); }}
    />
    <div className="combo-list" style={placement ? { maxHeight: `${placement.listMaxHeight}px` } : undefined}>
      {returnToAuto && <>
        <button type="button" className="combo-item combo-action" role="option" aria-selected={false}
          onClick={() => { setOpen(false); setQuery(""); returnToAuto(); }}>
          <Icon name="refresh" size={14} /><span>Return to automatic</span>
        </button>
        {filtered.length > 0 && <div className="combo-divider" aria-hidden="true" />}
      </>}
      {filtered.length === 0 && <div className="combo-empty">No matching models</div>}
      {profile && !options.some(option => option.lockReason) ? filtered.map(renderOption) : groupModels(filtered, preferredMachineId).map(group => {
        const { machineId, machineName, connection, lockReason } = group[0];
        const source = machineId === preferredMachineId ? " (Source)" : "";
        return <div key={machineId ?? "any"} role="group" aria-label={machineName + source}>
          <div className="combo-group-label">
            <MachineDot connection={connection} />
            <span className="combo-model-caption" title={machineName}>{machineName}</span>
            {source && <span>{source}</span>}
            {lockReason && <span className="combo-lock"><Icon name="lock" size={14} />Requires Git</span>}
          </div>
          {lockReason && <div role="status" className="combo-lock-reason">
            {lockReason}{rejected === lockReason && " Choose a model on the source Machine or use a Git repository."}
          </div>}
          {group.map(renderOption)}
        </div>;
      })}
    </div>
  </div>;

  return <div className="combo-wrap" ref={wrap}>
    <ComboButton
      flagsText={selected?.flagsText}
      type="button"
      ref={triggerRef}
      className={`combo-trigger${compact ? " compact" : ""}${profile ? "" : " combo-model-trigger"}`}
      aria-label={ariaLabel}
      aria-invalid={selected?.lockReason ? true : undefined}
      aria-haspopup="listbox"
      aria-expanded={open}
      disabled={disabled || (options.length === 0 && !returnToAuto)}
      onClick={() => {
        if (open) {
          setOpen(false);
          setQuery("");
        } else {
          setRejected(undefined);
          setOpen(true);
        }
      }}
    >
      {profile
        ? <ProfileTrigger selected={selected} triggerMachine={triggerMachine} triggerConnection={triggerConnection}
            showMachine={showMachine} placeholder={placeholder} />
        : selected ? <span className="combo-model-primary">
            <MachineDot connection={selected.connection} />
            <ModelName option={selected} />
          </span>
          : <span className="combo-placeholder">{value ? value : placeholder}</span>}
      {!profile && selected && <ModelMetadata option={selected} context="trigger" />}
      <Icon name={caret} size={14} className="combo-caret" />
    </ComboButton>
    {popoverNode && (typeof document !== "undefined" && document.body
      ? createPortal(popoverNode, wrap.current?.closest("dialog[open]") ?? document.body) : popoverNode)}
  </div>;
}
