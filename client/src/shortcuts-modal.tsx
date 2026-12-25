import { useId } from "react";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";
import { RIGHT_SIDEBAR_TABS } from "./right-sidebar-tabs";
import { shortcutLabels } from "./shortcut-keys";

interface ShortcutSection {
  title: string;
  rows: [string, string][];
}

function shortcutSections(mac: boolean): ShortcutSection[] {
  const { command, alt, shift, steer, editQueued } = shortcutLabels(mac);
  return [
    { title: "Global Navigation", rows: [
      ["Open quick search", command + "K"],
      ["Find", command + "F"],
      ["Find next", command + "G / Enter / F3"],
      ["Find previous", command + shift + "G / Shift+Enter / Shift+F3"],
      ["Show keyboard shortcuts", command + "/"],
      ["Open or close Settings", command + ","],
      ["Toggle left sidebar", command + "B"],
      ["Switch between Chat and Board", command + "\\"],
      ["Switch focused Chat or Board view", "← / →"],
      ["Send a quick message from the draft board", command + "↵"],
    ] },
    { title: "Right Sidebar", rows: [
      ["Toggle right sidebar", command + alt + "B"],
      ...RIGHT_SIDEBAR_TABS.flatMap((tab): [string, string][] => tab.shortcutKey ? [["Open " + tab.label, command + shift + tab.shortcutKey]] : []),
      ["Switch focused sidebar or browser tab", "← / →"],
      ["Focus browser address", command + "L"],
      ["Discard address changes", "Esc"],
      ["Resize a focused divider", "← / →"],
      ["Resize in larger steps", shift + "← / " + shift + "→"],
      ["Use minimum or maximum width", "Home / End"],
      ["Reset divider width", "Enter / 0"],
    ] },
    { title: "Composer", rows: [
      ["Send or queue a message", "Enter"],
      ["Insert a line break or continue a list", shift + "↵"],
      ["Steer the draft or first queued message", steer],
      ["Edit the last queued message at the start of the draft", editQueued],
      ["Recall sent messages in an empty draft", "↑ / ↓"],
      ["Stash or restore a prompt", command + "S"],
      ["Browse suggestions or stashed prompts", "↑ / ↓"],
      ["Accept a suggestion", "Tab / Enter"],
      ["Restore a selected prompt", "Enter"],
      ["Delete a stashed prompt", "Delete / Backspace"],
      ["Indent or outdent a Markdown list", "Tab / " + shift + "Tab"],
      ["Paste long text inline", command + shift + "V"],
      ["Dismiss a layer or stop a reply", "Esc"],
    ] },
    { title: "Context Menu & Dialogs", rows: [
      ["Open a focused tree row’s menu", shift + "F10 / Menu"],
      ["Browse menu items or search results", "↑ / ↓"],
      ["Jump to the first or last item", "Home / End"],
      ["Open or leave a submenu", "→ / ←"],
      ["Choose a menu item", "Enter / Space"],
      ["Open a search result", "Enter"],
      ["Close a menu and move focus", "Tab"],
      ["Cycle through dialog controls", "Tab / " + shift + "Tab"],
      ["Browse images in a preview", "← / →"],
      ["Close the current menu or dialog", "Esc"],
    ] },
  ];
}

export function ShortcutsModal({ mac, onClose }: { mac: boolean; onClose(): void }) {
  const titleId = useId();
  return <ModalDialog className="shortcuts-modal" aria-labelledby={titleId} initialFocus=".shortcuts-close" onDismiss={onClose} dismissOnBackdrop>
    <header className="modal-head">
      <h2 id={titleId}>Keyboard shortcuts</h2>
      <button type="button" className="shortcuts-close" aria-label="Close keyboard shortcuts" onClick={onClose}>
        <Icon name="close" size={16} />
      </button>
    </header>
    <div className="shortcuts-groups" role="region" aria-label="Shortcut groups" tabIndex={0}>
      {shortcutSections(mac).map(section => <section key={section.title} aria-label={section.title}>
        <h3>{section.title}</h3>
        <dl>{section.rows.map(([label, keys]) => <div key={label} className="shortcut-row">
          <dt>{label}</dt><dd><kbd>{keys}</kbd></dd>
        </div>)}</dl>
      </section>)}
    </div>
  </ModalDialog>;
}
