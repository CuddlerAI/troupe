import type { ReactNode } from "react";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";
import type { ProjectBoardState } from "./generated/contract";
import type { ProjectBoardStore } from "./project-board-store";
import { WidgetTemplates } from "./widget-templates";

export function WidgetLibrary({ store, board, saving, taskAction, taskError, boardError, onSaved, close }: {
  store: ProjectBoardStore;
  board: ProjectBoardState;
  saving: boolean;
  taskAction: ReactNode;
  taskError: string;
  boardError: string | null;
  onSaved?(): void;
  close(): void;
}) {
  const pinned = new Set(board.layout.map(tile => tile.widgetId));
  return <ModalDialog unstyled className="widget-library" aria-label="Widget library" onDismiss={close} dismissOnBackdrop>
    <header><h2>Widget library</h2>
      <button type="button" className="btn btn-xs" aria-label="Close widget library" onClick={close}><Icon name="close" size={14} /></button>
    </header>
    <ul>{board.widgets.map(widget => {
      const onBoard = pinned.has(widget.id);
      return <li key={widget.id}><div><strong>{widget.title}</strong><small>{widget.modes.join(" · ")}</small></div>
        <button type="button" className="btn btn-xs" disabled={saving} aria-label={`${onBoard ? "Remove" : "Add"} ${widget.title}`}
          onClick={async ({ currentTarget }) => {
            const saved = await store.setPinned(widget.id, !onBoard, board.revision);
            if (saved && currentTarget.isConnected) onSaved?.();
          }}>{onBoard ? "Remove" : "Add"}</button>
      </li>;
    })}</ul>
    {taskAction}
    {taskError && <p role="alert">{taskError}</p>}
    <WidgetTemplates board={board} store={store} saving={saving} onSaved={onSaved} />
    {boardError && <p role="alert">{boardError}</p>}
  </ModalDialog>;
}
