import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Icon } from "./icons";
import { hasCommandModifier, isMacPlatform, shortcutLabels } from "./shortcut-keys";
import { useComposerCompletion } from "./composer-completion";
import type { ContextUsage, QuotaLimitNotice, ConversationEntry, ConversationSendMode, QueuedMessage } from "./generated/contract";
import type { LocalConversationSuggestions } from "./conversation-suggestion-data";
import type { ControlClient } from "./control-client";
import { AttachmentPreview, attachmentExtension, attachmentSize, useAttachmentImage } from "./attachment-preview";
import {
  attachFiles, blankDraft, canSendDraft, dismissDraftError, editMessage, pastedTextFile, removeAttachment, retryAttachment, sendMessage, setDraftQuote,
  type DraftAttachment, type UnsentMessage,
} from "./conversation-drafts";
import { composerHistory, recallHistory, type HistoryItem } from "./composer-history";
import { editMarkdown } from "./composer-markdown";
import { useContextUsage, UsageLimitCard } from "./composer-context-usage";
import { QuoteBar } from "./composer-quote";
import { useComposerQueue } from "./composer-queue";
import { useComposerFocus } from "./composer-focus";
import { useComposerStash } from "./composer-stash-menu";
import { consumeOverlayEscape } from "./escape-stack";
import type { WorkspaceStorage } from "./control-storage";
import { ModelCombobox, type ModelOption, type ProfileMachine } from "./model-spec";

export { editMessage, sendMessage, unsentMessages, type UnsentMessage } from "./conversation-drafts";
export interface ManagerStatus { text?: string; detail?: string; canSend: boolean; starting?: boolean }

export function sendsOnKey({ key, shiftKey, isComposing, keyCode }: Pick<KeyboardEvent, "key" | "shiftKey" | "isComposing"> & { keyCode?: number }) {
  return key === "Enter" && !shiftKey && !isComposing && keyCode !== 229;
}

export function ConversationDropArea({ client, sessionId, enabled, children }: {
  client: ControlClient; sessionId: string; enabled: boolean; children: ReactNode;
}) {
  const [dragging, setDragging] = useState(false);
  const depth = useRef(0);
  useEffect(() => {
    if (!dragging) return;
    const reset = () => {
      depth.current = 0;
      setDragging(false);
    };
    window.addEventListener("dragend", reset);
    window.addEventListener("blur", reset);
    return () => {
      window.removeEventListener("dragend", reset);
      window.removeEventListener("blur", reset);
    };
  }, [dragging]);
  return <div className="stage-pane composer-drop-area" onDragEnter={event => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    depth.current += 1;
    setDragging(true);
  }} onDragOver={event => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = enabled ? "copy" : "none";
  }} onDragLeave={() => {
    if (!depth.current) return;
    depth.current = Math.max(0, depth.current - 1);
    if (!depth.current) setDragging(false);
  }} onDrop={event => {
    if (!event.dataTransfer.types.includes("Files") && !event.dataTransfer.files.length) return;
    event.preventDefault();
    depth.current = 0;
    setDragging(false);
    if (enabled) attachFiles(client, sessionId, Array.from(event.dataTransfer.files));
  }}>
    {children}
    {enabled && dragging && <div className="composer-drop-overlay"><strong>Drop files to attach</strong></div>}
  </div>;
}

function ImageThumbnail({ item }: { item: DraftAttachment }) {
  const { url } = useAttachmentImage(item, true);
  return url ? <img src={url} alt={item.name} /> : null;
}

function AttachmentStrip({ client, sessionId, draft }: { client: ControlClient; sessionId: string; draft: UnsentMessage }) {
  const [previewId, setPreviewId] = useState<string>();
  const preview = draft.attachments.find(item => item.id === previewId);
  const images = draft.attachments.filter(item => item.kind === "image");
  return <>
    <div className="composer-draft-strip">
      {draft.attachments.map(item => {
        const image = item.kind === "image";
        const progress = Math.floor(item.receivedBytes / item.sizeBytes * 100);
        return <div key={item.id} className={image ? "composer-image-tile" : "composer-file-tile"} data-state={item.status}>
          <button type="button" className="composer-attachment" title={item.name} aria-label={`Preview ${item.name}`} onClick={() => setPreviewId(item.id)}>
            {image ? <>
              <ImageThumbnail item={item} />
              <span className="composer-image-number">#{images.indexOf(item) + 1}</span>
              {item.status === "uploading" && <progress value={item.receivedBytes} max={item.sizeBytes} aria-label={`Uploading ${item.name}`} />}
            </> : <>
              <span className="composer-file-ext">{attachmentExtension(item.name)}</span>
              <span className="composer-file-meta">
                <span>{item.name}</span>
                <small>{item.status === "ready" ? attachmentSize(item.sizeBytes) : item.status === "uploading" ? `Uploading ${progress}%` : item.status === "removing" ? "Removing..." : "Upload failed"}</small>
              </span>
            </>}
          </button>
          {item.status === "failed" && <button type="button" className="composer-retry" aria-label={`Retry ${item.name}`}
            onClick={() => retryAttachment(client, sessionId, item.id)}><Icon name="refresh" size={14} /></button>}
          <button type="button" className="composer-remove" aria-label={`Remove ${item.name}`} disabled={draft.sending || item.status === "removing"}
            onClick={() => void removeAttachment(client, sessionId, item.id)}><Icon name="close" size={14} /></button>
        </div>;
      })}
    </div>
    {preview && <AttachmentPreview initialId={preview.id} items={preview.kind === "image" ? images : [preview]} onClose={() => setPreviewId(undefined)} />}
  </>;
}

const emptyQueue: readonly QueuedMessage[] = [];

export function ConversationInput({
  client,
  sessionId,
  entries,
  storage,
  active = true,
  mac,
  unsent = blankDraft,
  status,
  replying = false,
  queuedMessages = emptyQueue,
  queuePaused = false,
  contextUsage,
  quotaLimit,
  onOpenManagerTerminal,
  onInterrupt,
  managerModelId,
  localSuggestions,
  modelOptions,
  modelMachine,
  onSwitchManagerModel,
  switchingModel = false,
  disableModelSwitch = false,
  frozen = false,
  placeholder = "Message Manager, paste an image, or drop files...",
}: {
  client: ControlClient;
  sessionId: string;
  entries?: ConversationEntry[];
  storage?: WorkspaceStorage;
  active?: boolean;
  mac?: boolean;
  unsent?: UnsentMessage;
  status: ManagerStatus;
  replying?: boolean;
  queuedMessages?: readonly QueuedMessage[];
  queuePaused?: boolean;
  contextUsage?: ContextUsage | null;
  quotaLimit?: QuotaLimitNotice | null;
  onOpenManagerTerminal?(): void;
  onInterrupt?(): Promise<unknown>;
  managerModelId?: string;
  localSuggestions?: LocalConversationSuggestions;
  modelOptions?: ModelOption[];
  modelMachine?: ProfileMachine;
  onSwitchManagerModel?(profileId: string): void;
  switchingModel?: boolean;
  disableModelSwitch?: boolean;
  frozen?: boolean;
  placeholder?: string;
}) {
  const editable = status.canSend && !unsent.sending && !frozen;
  const [recalled, setRecalled] = useState<HistoryItem | null>(null);
  const completion = useComposerCompletion(client, sessionId, managerModelId, unsent.text, editable && !recalled, localSuggestions);
  const stash = useComposerStash(storage, completion.field.ref, unsent.text, editable, mac, completion.applyEdit, completion.dismiss);
  const history = useMemo(() => composerHistory(entries ?? []), [entries]);
  const shiftPaste = useRef(false);
  useLayoutEffect(() => { setRecalled(null); }, [sessionId]);
  useLayoutEffect(() => {
    if (recalled && recalled.text !== unsent.text) setRecalled(null);
  }, [recalled, unsent.text]);
  const modelButton = useRef<HTMLButtonElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const uploading = unsent.attachments.some(item => item.status === "uploading");
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState("");
  const stopLock = useRef<{ timer: ReturnType<typeof setTimeout>; waiting: boolean } | null>(null);
  function releaseStop() {
    if (stopLock.current) clearTimeout(stopLock.current.timer);
    stopLock.current = null;
    setStopping(false);
  }
  useLayoutEffect(() => {
    const attempt = stopLock.current;
    if (replying) return;
    setStopError("");
    if (!attempt?.waiting) return;
    clearTimeout(attempt.timer);
    attempt.waiting = false;
    attempt.timer = setTimeout(releaseStop, 500);
  }, [replying]);
  useEffect(() => () => {
    if (stopLock.current) clearTimeout(stopLock.current.timer);
    stopLock.current = null;
  }, []);
  const showStop = (replying || stopping) && !!onInterrupt && !unsent.sending && !unsent.text.trim() && !unsent.attachments.length;
  const canStop = replying && !!onInterrupt && editable && !stopping;
  const queue = useComposerQueue(client, sessionId, queuedMessages, queuePaused, editable && !stopping, completion.field.ref, !status.starting);
  const queueActive = status.starting || replying || queuedMessages.length > 0;
  const keys = shortcutLabels(mac ?? isMacPlatform());
  const usage = useContextUsage(sessionId, contextUsage, {
    blocked: !active || !!completion.panel || stash.open,
    dismissInputPanels: () => { stash.close(); completion.dismiss(); },
    closeHigherLayer: queue.cancelEdit,
    onCompact: editable && !stopping && !queue.busy ? async () => {
      if (stopLock.current || queue.isBusy()) return;
      await client.call("conversation.send", { sessionId, text: "/compact", mode: queueActive ? "queue" : "auto" });
    } : undefined,
  });
  useComposerFocus(completion.field.ref, editable && active && !stash.open && !completion.panel && !usage.open, completion.applyEdit);
  const modelSwitchDisabled = switchingModel || status.starting || disableModelSwitch || frozen;
  const switchModel = !modelSwitchDisabled && onSwitchManagerModel && modelOptions?.some(option => option.id !== managerModelId)
    ? () => { modelButton.current?.focus(); modelButton.current?.click(); } : undefined;
  const sendLabel = queueActive ? "Queue message" : "Send";
  const canSend = !stopping && !showStop && !queue.busy && editable && canSendDraft(unsent);
  function removeQuote() {
    setDraftQuote(sessionId);
    completion.field.ref.current?.focus();
  }
  function send(mode: ConversationSendMode) {
    if (!canSend || stopLock.current || queue.isBusy()) return;
    setStopError("");
    void sendMessage(client, sessionId, mode);
  }
  const statusText = stopping ? "Stopping..." : uploading ? "Uploading..." : status.text;
  const stopLabel = stopping ? "Stopping..." : "Stop generation";
  async function interrupt() {
    if (!canStop || !onInterrupt || stopLock.current) return;
    setStopError("");
    setStopping(true);
    const timer = setTimeout(() => {
      releaseStop();
      setStopError("Manager is still replying. Try stopping again.");
    }, 10_000);
    const attempt = { timer, waiting: true };
    stopLock.current = attempt;
    try {
      await onInterrupt();
    } catch (error) {
      if (stopLock.current !== attempt || !attempt.waiting) return;
      releaseStop();
      setStopError(error instanceof Error ? error.message : "Could not stop generation. Try again.");
    }
  }
  return <form className="composer-shell conversation-input" aria-label="Message Manager" onSubmit={event => {
    event.preventDefault();
    send(queueActive ? "queue" : "auto");
  }}>
    <UsageLimitCard notice={quotaLimit} onSwitchModel={switchModel} onOpenTerminal={onOpenManagerTerminal} />
    {queue.panel}
    <div className="composer-box">
      {unsent.quote && <QuoteBar quote={unsent.quote} sessionId={sessionId} disabled={!editable} onRemove={removeQuote} />}
      {!!unsent.attachments.length && <AttachmentStrip client={client} sessionId={sessionId} draft={unsent} />}
      {stash.panel}
      {completion.panel}
      <textarea
        className="composer-input"
        {...completion.field}
        {...stash.field}
        onBlur={() => {
          shiftPaste.current = false;
          stash.close();
          completion.field.onBlur();
        }}
        onKeyUp={event => {
          shiftPaste.current = event.shiftKey;
          completion.field.onKeyUp(event);
        }}
        data-manager-input={sessionId}
        aria-label="Message to Manager"
        rows={2}
        placeholder={placeholder}
        value={unsent.text}
        disabled={!status.canSend || frozen}
        readOnly={unsent.sending}
        onPaste={event => {
          const items = Array.from(event.clipboardData.items ?? []).filter(item => item.kind === "file")
            .map(item => item.getAsFile()).filter((file): file is File => file !== null);
          const files = items.length ? items : Array.from(event.clipboardData.files ?? []);
          if (!files.length) {
            if (!editable || shiftPaste.current || (event.nativeEvent as ClipboardEvent & { shiftKey?: boolean }).shiftKey) return;
            const text = event.clipboardData.getData?.("text/plain");
            const file = text && pastedTextFile(text, unsent.attachments);
            if (!file) return;
            files.push(file);
          }
          event.preventDefault();
          if (editable) attachFiles(client, sessionId, files);
        }}
        onChange={event => {
          stash.close();
          setRecalled(null);
          completion.syncSelection(event.currentTarget);
          editMessage(sessionId, event.currentTarget.value);
        }}
        onKeyDown={event => {
          shiftPaste.current = event.shiftKey;
          if (event.defaultPrevented) return;
          if (completion.composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
            if (event.key === "Escape") event.stopPropagation();
            return;
          }
          if (event.key === "Escape" && (event.repeat || consumeOverlayEscape())) {
            event.preventDefault();
            event.stopPropagation();
            return;
          }
          const input = event.currentTarget;
          if (event.key === "Enter" && hasCommandModifier(event, mac) && !event.shiftKey && !event.altKey && queueActive) {
            event.preventDefault();
            if (status.starting || !editable || stopLock.current || queue.isBusy() || event.repeat) return;
            const steerHead = !unsent.text.trim() && !unsent.attachments.length && !unsent.quote;
            if (steerHead ? !queuedMessages.length : !canSend) return;
            stash.close();
            completion.dismiss();
            if (steerHead) queue.steerFirst();
            else send("steer");
            return;
          }
          if (queueActive && event.key === "Enter" && (event.altKey || event.ctrlKey || event.metaKey)) return;
          if (event.key === "ArrowUp" && event.altKey && !event.shiftKey && !event.ctrlKey && !event.metaKey &&
              editable && !stopLock.current && !queue.isBusy() && queuedMessages.length && input.selectionStart === 0 && input.selectionEnd === 0) {
            event.preventDefault();
            stash.close();
            completion.dismiss();
            queue.editLatest();
            return;
          }
          if (completion.handleKey(event) || stash.handleKey(event)) return;
          if (event.key === "Escape" && queue.cancelEdit()) {
            event.preventDefault();
            event.stopPropagation();
            return;
          }
          if (event.key === "Escape" && usage.dismiss()) {
            event.preventDefault();
            event.stopPropagation();
            return;
          }
          if (event.key === "Escape" && unsent.quote && editable) {
            event.preventDefault();
            event.stopPropagation();
            removeQuote();
            return;
          }
          if (event.key === "Escape" && canStop && document.activeElement === input) {
            event.preventDefault();
            event.stopPropagation();
            void interrupt();
            return;
          }
          if (editable && !completion.panel && !stash.open && !event.altKey && !event.ctrlKey && !event.metaKey) {
            if (!event.shiftKey && !unsent.attachments.length && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
              const result = recallHistory(history, recalled, input.value, input.selectionStart, input.selectionEnd, event.key);
              if (result) {
                event.preventDefault();
                if (recalled && result.recalled?.id === recalled.id) return;
                setRecalled(result.recalled);
                completion.applyEdit(result.text);
                return;
              }
            }
            const result = editMarkdown(input.value, input.selectionStart, input.selectionEnd, event.key, event.shiftKey);
            if (result) {
              event.preventDefault();
              completion.applyEdit(result.text, result.start, result.end);
              return;
            }
          }
          if (!sendsOnKey(event.nativeEvent)) return;
          event.preventDefault();
          if (canSend) event.currentTarget.form?.requestSubmit();
        }}
      />
      {queueActive && editable && !stopping && <p className="composer-queue-hint">
        <span><kbd>Enter</kbd> queue</span>
        {!status.starting && <>{" · "}<span><kbd>{keys.steer}</kbd> steer</span></>}
        {(!status.starting || queuedMessages.length > 0) && <>{" · "}<span><kbd>{keys.editQueued}</kbd> edit queued</span></>}
      </p>}
      <div className="composer-foot">
        <div className="composer-foot-left">
          <input type="file" multiple hidden ref={picker} onChange={event => {
            attachFiles(client, sessionId, Array.from(event.currentTarget.files ?? []));
            event.currentTarget.value = "";
          }} />
          <button type="button" className="composer-plus" aria-label="Attach file" title="Attach file"
            disabled={!editable} onClick={() => picker.current?.click()}><Icon name="plus" size={16} /></button>
          {stash.badge}
          {statusText && <p className="manager-status">{statusText}{!stopping && !uploading && status.detail && <span> · {status.detail}</span>}</p>}
        </div>
        <div className="composer-foot-right">
          {usage.indicator}
          {modelOptions && onSwitchManagerModel && <div className="composer-combo">
            <ModelCombobox
              compact
              profile
              {...modelMachine}
              caret="chevron-down"
              align="right"
              triggerRef={modelButton}
              ariaLabel="Manager model"
              value={managerModelId ?? ""}
              options={modelOptions}
              disabled={modelSwitchDisabled}
              onChange={onSwitchManagerModel}
            />
          </div>}
          {showStop
            ? <button type="button" className="btn composer-send composer-stop" aria-label={stopLabel} title={stopLabel}
                disabled={!canStop} onClick={() => void interrupt()}>
                {stopping ? <Icon name="spinner" className="composer-spinner" /> : <Icon name="stop-solid" />}
              </button>
            : <button type="submit" className="btn btn-primary composer-send" aria-label={sendLabel} title={sendLabel} disabled={!canSend}>
                <Icon name={queueActive ? "queue-up" : "arrow-up"} size={16} />
              </button>}
        </div>
      </div>
      {(stopError || stash.error || usage.error || unsent.error) && <div className="composer-error"><p role="alert">{stopError || stash.error || usage.error || unsent.error}</p>
        <button type="button" aria-label="Dismiss error" onClick={() => stopError ? setStopError("") : stash.error ? stash.clearError() : usage.error ? usage.clearError() : dismissDraftError(sessionId)}><Icon name="close" size={14} /></button></div>}
    </div>
  </form>;
}
