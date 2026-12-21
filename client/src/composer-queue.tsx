import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { Icon } from "./icons";
import type { ControlClient } from "./control-client";
import { consumeOverlayEscape } from "./escape-stack";
import type { QueuedMessage } from "./generated/contract";

interface QueueEdit {
  id: string;
  text: string;
  removed: string[];
}

function QueueEditor({ message, edit, field, disabled, busy, onChange, onSave, onCancel }: {
  message: QueuedMessage;
  edit: QueueEdit;
  field: RefObject<HTMLTextAreaElement | null>;
  disabled: boolean;
  busy: boolean;
  onChange(edit: QueueEdit): void;
  onSave(): void;
  onCancel(): void;
}) {
  const composing = useRef(false);
  useLayoutEffect(() => {
    const textarea = field.current;
    if (textarea) {
      textarea.focus();
      textarea.setSelectionRange(textarea.value.length, textarea.value.length);
    }
  }, [message.id, field]);
  const kept = message.attachments.filter(item => !edit.removed.includes(item.id));
  return <div className="queue-editor" onKeyDown={event => {
    if (event.key !== "Escape") return;
    event.stopPropagation();
    if (event.defaultPrevented || composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    event.preventDefault();
    if (!consumeOverlayEscape()) onCancel();
  }}>
    <textarea ref={field} aria-label="Edit queued message" rows={2} readOnly={disabled} value={edit.text}
      onChange={event => onChange({ ...edit, text: event.currentTarget.value })}
      onCompositionStart={() => { composing.current = true; }} onCompositionEnd={() => { composing.current = false; }}
      onBlur={() => { composing.current = false; }} />
    {kept.length > 0 && <div className="queue-attachments">{kept.map(item =>
      <button key={item.id} type="button" aria-label={`Remove ${item.name}`} title={`Remove ${item.name}`} disabled={disabled}
        onClick={() => onChange({ ...edit, removed: [...edit.removed, item.id] })}><span>{item.name}</span> <Icon name="close" size={14} /></button>)}</div>}
    <div className="queue-actions">
      <button type="button" disabled={disabled || (!edit.text.trim() && !kept.length)} onClick={onSave}>Save</button>
      <button type="button" disabled={busy} onClick={onCancel}>Cancel</button>
    </div>
  </div>;
}

type QueueTarget = { kind: "message"; id: string } | { kind: "head" } | { kind: "resume" };

export function useComposerQueue(client: ControlClient, sessionId: string, messages: readonly QueuedMessage[], paused: boolean,
  enabled: boolean, input: RefObject<HTMLTextAreaElement | null>, canDeliver = true) {
  const [edit, setEdit] = useState<QueueEdit | null>(null);
  const [error, setError] = useState<{ message: string; target: QueueTarget } | null>(null);
  const [busy, setBusy] = useState(false);
  const pending = useRef<QueueTarget | null>(null);
  const editor = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    setEdit(null);
    setError(null);
    setBusy(false);
    return () => { pending.current = null; };
  }, [client, sessionId]);
  useLayoutEffect(() => {
    if (edit && !messages.some(message => message.id === edit.id)) {
      setEdit(null);
      if (document.activeElement === document.body) input.current?.focus();
    }
  }, [messages, edit, input]);
  useLayoutEffect(() => {
    function missing(target: QueueTarget) {
      if (target.kind === "message") return !messages.some(message => message.id === target.id);
      if (target.kind === "head") return !messages.length;
      return !messages.length && !paused;
    }
    setError(current => current && missing(current.target) ? null : current);
    if (pending.current && missing(pending.current)) {
      pending.current = null;
      setBusy(false);
    }
  }, [messages, paused]);
  useLayoutEffect(() => {
    if (!paused) setError(current => current?.target.kind === "resume" ? null : current);
  }, [paused]);

  async function run(target: QueueTarget, failure: string, request: () => Promise<unknown>, onSuccess?: () => void) {
    if (!enabled || pending.current) return;
    pending.current = target;
    setBusy(true);
    setError(null);
    try {
      await request();
      if (pending.current === target) onSuccess?.();
    } catch {
      if (pending.current === target) setError({ target, message: failure + " Try again." });
    } finally {
      if (pending.current === target) {
        pending.current = null;
        setBusy(false);
      }
    }
  }
  function startEdit(message?: QueuedMessage) {
    if (!enabled || pending.current || !message) return;
    if (edit?.id === message.id) editor.current?.focus();
    else setEdit({ id: message.id, text: message.text, removed: [] });
  }
  function cancelEdit() {
    if (!edit) return false;
    setEdit(null);
    input.current?.focus();
    return true;
  }
  function steer(message?: QueuedMessage) {
    if (!canDeliver || !messages.length) return;
    void run(message ? { kind: "message", id: message.id } : { kind: "head" }, "Could not send the queued message.",
      () => client.call("conversation.queueSteer", { sessionId, ...(message && { messageId: message.id }) }));
  }
  function resume() {
    if (canDeliver && paused) void run({ kind: "resume" }, "Could not resume the queue.", () => client.call("conversation.queueResume", { sessionId }));
  }
  function move(index: number, offset: number) {
    const ids = messages.map(message => message.id);
    const other = index + offset;
    if (other < 0 || other >= ids.length) return;
    [ids[index], ids[other]] = [ids[other], ids[index]];
    void run({ kind: "message", id: messages[index].id }, "Could not reorder the queue.", () => client.call("conversation.queueReorder", { sessionId, messageIds: ids }));
  }
  function save(message: QueuedMessage, draft: QueueEdit) {
    const removed = message.attachments.filter(item => draft.removed.includes(item.id)).map(item => item.id);
    if (!draft.text.trim() && removed.length === message.attachments.length) return;
    void run({ kind: "message", id: message.id }, "Could not save the queued message.", () => client.call("conversation.queueUpdate", { sessionId, messageId: message.id, text: draft.text,
      ...(removed.length > 0 && { removeAttachmentIds: removed }) }), () => {
        if (document.activeElement === document.body || document.activeElement?.closest(".queue-editor")) input.current?.focus();
        setEdit(null);
      });
  }
  const disabled = !enabled || busy;
  const panel = (messages.length > 0 || paused || error) && <section className="composer-queue" aria-label="Queued messages">
    {paused && <div className="queue-paused"><strong>Queue paused</strong>
      <button type="button" disabled={disabled || !canDeliver} onClick={resume}>Resume</button></div>}
    {!!messages.length && <ol>{messages.map((message, index) => <li key={message.id}>
      <span className="queue-position" aria-hidden="true">{index + 1}</span>
      <div className="queue-message">
        {message.quote && <blockquote><strong>{message.quote.author}</strong> {message.quote.excerpt}</blockquote>}
        {edit?.id === message.id ? <QueueEditor message={message} edit={edit} field={editor} disabled={disabled} busy={busy} onChange={setEdit}
          onSave={() => save(message, edit)} onCancel={cancelEdit} /> : <>
          {message.text && <p className="queue-preview" title={message.text}>{message.text}</p>}
          {message.attachments.length > 0 && <span className="queue-count">{message.attachments.length}
            {message.attachments.length === 1 ? " attachment" : " attachments"}</span>}
          <div className="queue-actions">
            <button type="button" disabled={disabled || !canDeliver} onClick={() => steer(message)}>Send now</button>
            <button type="button" disabled={disabled} onClick={() => startEdit(message)}>Edit</button>
            <button type="button" disabled={disabled || index === 0} onClick={() => move(index, -1)}>Move up</button>
            <button type="button" disabled={disabled || index === messages.length - 1} onClick={() => move(index, 1)}>Move down</button>
            <button type="button" disabled={disabled} onClick={() => void run({ kind: "message", id: message.id }, "Could not delete the queued message.",
              () => client.call("conversation.queueDelete", { sessionId, messageId: message.id }))}>Delete</button>
          </div>
        </>}
      </div>
    </li>)}</ol>}
    {error && <div className="queue-error"><span role="alert">{error.message}</span>
      <button type="button" aria-label="Dismiss queue error" onClick={() => setError(null)}>Dismiss</button></div>}
  </section>;
  return { panel, busy, isBusy: () => !!pending.current, editLatest: () => startEdit(messages.at(-1)), steerFirst: () => steer(), cancelEdit };
}
