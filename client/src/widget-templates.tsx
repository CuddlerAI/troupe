import { useRef, useState } from "react";
import type { BoardTemplate, ProjectBoardState, TemplateConflict } from "./generated/contract";
import type { ProjectBoardStore } from "./project-board-store";
import { useRequest } from "./use-request";

async function readTemplate(file: File): Promise<BoardTemplate> {
  const text = await file.text();
  let template: BoardTemplate;
  try {
    template = JSON.parse(text);
  } catch {
    throw new Error("Choose a valid JSON file.");
  }
  if (template?.schemaVersion !== 1 || !Array.isArray(template.widgets) ||
      !template.widgets.every(widget => typeof widget?.id === "string")) {
    throw new Error("Choose a version 1 board template with a widgets array.");
  }
  return template;
}

export function WidgetTemplates({ board, store, saving, onSaved }: {
  board: ProjectBoardState;
  store: ProjectBoardStore;
  saving: boolean;
  onSaved?(): void;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const transfer = useRequest();
  const [widgetId, setWidgetId] = useState("");
  const [pending, setPending] = useState<{ template: BoardTemplate; revision: number; conflicts: string[] } | null>(null);
  const [notice, setNotice] = useState("");
  const busy = saving || transfer.busy;
  const customWidgets = board.widgets.filter(widget => !widget.id.startsWith("builtin:"));
  const selection = customWidgets.some(widget => widget.id === widgetId) ? widgetId : "";

  async function download() {
    setNotice("");
    const template = await store.exportTemplate(selection || undefined);
    const link = document.createElement("a");
    link.download = selection ? selection.replace(/[^a-zA-Z0-9_-]/g, "-") + ".json" : "project-board.json";
    link.href = URL.createObjectURL(new Blob([JSON.stringify(template, null, 2)], { type: "application/json" }));
    try {
      link.click();
    } finally {
      URL.revokeObjectURL(link.href);
    }
  }

  async function apply(template: BoardTemplate, revision: number, conflictPolicy: TemplateConflict) {
    const saved = await store.importTemplate(template, revision, conflictPolicy);
    setPending(null);
    if (saved && picker.current?.isConnected) {
      setNotice("Import complete.");
      onSaved?.();
    }
  }

  async function choose(file: File) {
    setPending(null);
    setNotice("");
    const template = await readTemplate(file);
    const existing = new Set(customWidgets.map(widget => widget.id));
    const conflicts = template.widgets.map(widget => widget.id).filter(id => existing.has(id));
    if (conflicts.length) setPending({ template, revision: board.revision, conflicts });
    else await apply(template, board.revision, "skip");
  }

  return <footer className="widget-templates">
    {customWidgets.length > 0 && <label className="field">Export scope
      <select className="input" value={selection} disabled={busy} onChange={event => setWidgetId(event.currentTarget.value)}>
        <option value="">Entire board</option>
        {customWidgets.map(widget => <option key={widget.id} value={widget.id}>{widget.title}</option>)}
      </select>
    </label>}
    <div className="widget-template-buttons">
      <button className="btn btn-xs" type="button" disabled={busy} onClick={() => void transfer.run(download)}>Export JSON</button>
      <button className="btn btn-xs" type="button" disabled={busy} onClick={() => picker.current?.click()}>Import JSON</button>
      <input hidden ref={picker} type="file" accept=".json,application/json" onChange={event => {
        const file = event.currentTarget.files?.[0];
        event.currentTarget.value = "";
        if (file) void transfer.run(() => choose(file));
      }} />
    </div>
    {pending && <fieldset>
      <legend>Matching widgets</legend>
      <p>{pending.conflicts.join(", ")}</p>
      <div className="widget-template-buttons">
        {([["skip", "Skip"], ["copy", "Import as Copy"], ["overwrite", "Overwrite"]] as const).map(([policy, label]) =>
          <button className="btn btn-xs" type="button" key={policy} disabled={busy}
            onClick={() => void transfer.run(() => apply(pending.template, pending.revision, policy))}>{label}</button>)}
      </div>
    </fieldset>}
    {transfer.error && <p role="alert">{transfer.error}</p>}
    {notice && <p role="status">{notice}</p>}
  </footer>;
}
