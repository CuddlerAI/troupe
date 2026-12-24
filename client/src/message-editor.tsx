import { useRef } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { ControlClient } from "./control-client";
import { sendsOnKey } from "./conversation-input";
import { useEscapeHandler } from "./escape-stack";
import type { ConversationAttachment } from "./generated/contract";
import { Icon } from "./icons";
import { canResend, retainedAttachments } from "./message-edit";

interface Draft {
  entryId: string;
  text: string;
  files: ConversationAttachment[];
  error?: string;
}

export function createPendingRewinds() {
  return createStore<Record<string, boolean>>(() => ({}));
}

export function createMessageEditor() {
  return createStore<{ draft?: Draft }>(() => ({}));
}

function resize(field: HTMLTextAreaElement) {
  field.style.height = "auto";
  field.style.height = field.scrollHeight + "px";
}

function focusEditor(field: HTMLTextAreaElement | null) {
  if (!field) return;
  resize(field);
  field.focus({ preventScroll: true });
  field.setSelectionRange(field.value.length, field.value.length);
  field.closest(".msg-edit-box")?.scrollIntoView({ block: "nearest" });
}

export function MessageEditor({ client, sessionId, hint, editor, pending, allowed, onSent }: {
  client: ControlClient;
  sessionId: string;
  hint?: string;
  editor: ReturnType<typeof createMessageEditor>;
  pending: ReturnType<typeof createPendingRewinds>;
  allowed: boolean;
  onSent(entryId: string): void;
}) {
  const draft = useStore(editor, state => state.draft);
  const busy = useStore(pending, state => !!state[sessionId]);
  const box = useRef<HTMLDivElement>(null);
  function cancel() {
    if (pending.getState()[sessionId]) return;
    box.current?.closest("article")?.focus({ preventScroll: true });
    editor.setState({ draft: undefined });
  }
  useEscapeHandler(!!draft, () => {
    const active = document.activeElement;
    if (active && active !== document.body && !box.current?.closest("article")?.contains(active)) return false;
    cancel();
  });
  if (!draft) return null;
  const { entryId, text, files, error } = draft;
  const enabled = allowed && !busy && canResend(text, files);
  function update(patch: Partial<Draft>) {
    if (!pending.getState()[sessionId] && draft) editor.setState({ draft: { ...draft, ...patch } });
  }
  async function submit() {
    if (!enabled || pending.getState()[sessionId] || !draft) return;
    const attempt = { ...draft, error: undefined };
    editor.setState({ draft: attempt });
    pending.setState({ [sessionId]: true });
    try {
      await client.call("conversation.editAndResend", { sessionId, entryId, text, attachmentIds: files.map(file => file.id) });
      if (editor.getState().draft !== attempt) return;
      editor.setState({ draft: undefined });
      onSent(entryId);
    } catch (reason) {
      if (editor.getState().draft === attempt) {
        editor.setState({ draft: { ...attempt, error: (reason instanceof Error ? reason.message : String(reason)) || "Could not resend message." } });
      }
    } finally {
      pending.setState(current => {
        const next = { ...current };
        delete next[sessionId];
        return next;
      }, true);
    }
  }
  return <div className="msg-edit-box" role="region" aria-label="Edit message" ref={box}>
    {files.length > 0 && <div className="msg-edit-files">{files.map(file =>
      <span className="msg-edit-file" key={file.id}>
        <Icon name={file.kind === "image" ? "image" : "file"} size={14} />
        <span title={file.name}>{file.name}</span>
        <button type="button" disabled={busy} aria-label={`Remove ${file.name}`}
          onClick={() => update({ files: retainedAttachments(files, file.id) })}><Icon name="close" size={14} /></button>
      </span>)}</div>}
    <textarea className="msg-edit-textarea" rows={1} ref={focusEditor} aria-label="Edit message text"
      placeholder="Edit your message..." readOnly={busy} value={text}
      onChange={event => { resize(event.currentTarget); update({ text: event.currentTarget.value }); }}
      onKeyDown={event => {
        if (sendsOnKey(event.nativeEvent)) {
          event.preventDefault();
          if (!event.repeat) void submit();
        }
      }} />
    {error && <div role="alert" className="msg-edit-error">
      <span>{error}</span>
      <button type="button" aria-label="Dismiss edit error" onClick={() => update({ error: undefined })}><Icon name="close" size={14} /></button>
    </div>}
    <div className="msg-edit-footer">
      <span role="status">{!busy && hint && <Icon name="undo" size={14} />}
        {busy ? "Rewinding context..." : hint ?? "Esc to cancel · Enter to send"}</span>
      <div className="msg-edit-buttons">
        <button type="button" className="btn btn-sm" disabled={busy} onClick={cancel}>Cancel</button>
        <button type="button" className="btn btn-primary btn-sm" disabled={!enabled} onClick={() => void submit()}>Send</button>
      </div>
    </div>
  </div>;
}
