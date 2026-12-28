import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator } from "playwright-core";
import type { ConversationEntry } from "../../src/generated/contract";
import { FakeRpcError } from "../fake-control";
import { sessionScenario } from "../session-scenario";
import { checkUiBaseline, eachWindow } from "./browser";
import { addProfile } from "./workspace-showcase";

const prompt = "Check the keyboard shortcuts in the new dialog.\nSummarize the changes.";

function scenario() {
  const task = sessionScenario();
  addProfile(task, { machine: "gpu-box-01-prod-01-accelerator-remote-machine", model: "gpt-5.4-codex-2026-03-05-extra-long-context" });
  const session = task.update({ name: "Keyboard navigation", currentProfileId: "cli-profile:dev",
    managerState: { kind: "known", activity: { kind: "idle" } } });
  task.transcribe({ user: prompt }, { kind: "thought", stepId: "review", text: "Reviewing keyboard shortcuts." },
    { kind: "manager", options: [], text: "Escape closes the active dialog. Tab moves between controls in the order they appear." });
  const last: ConversationEntry = { id: "last", sessionId: session.id, turnId: "followup", createdAt: new Date().toISOString(),
    content: { kind: "user", text: "Verify the checklist in a narrow window.", attachments: [
      { id: "notes", name: "checklist.md", kind: "file", mimeType: "text/markdown", sizeBytes: 812, remotePath: "/checklist.md" },
    ] } };
  task.control.emit({ kind: "conversationAppended", entry: last });
  task.control.emit({ kind: "conversationAppended", entry: { ...last, id: "response",
    content: { kind: "manager", options: [], text: "The controls fit at 800 × 600." } } });
  task.control.handle("conversation.editAndResend", input => {
    if (input.entryId === last.id) throw new FakeRpcError("Could not restart Manager. Try again.", -32000);
    const entry: ConversationEntry = { ...last, id: "replacement", content: { kind: "user", text: input.text } };
    task.control.emit({ kind: "conversationRewound", sessionId: session.id, beforeEntryId: input.entryId });
    task.control.emit({ kind: "conversationAppended", entry });
    task.update({ conversationState: { kind: "replying" } });
    return entry;
  });
  return task.control;
}

async function checkGap(user: Locator, next: Locator) {
  const bubble = (await user.locator(".msg-user-wrap").boundingBox())!;
  const output = (await next.boundingBox())!;
  assert.equal(output.y - bubble.y - bubble.height, 44, "Leave 44px from the user message to the next model output");
}

export function checkMessageEditWindows() {
  return eachWindow(scenario, async (page, size, out) => {
    const first = page.locator(".quote-entry").first();
    const last = page.locator('[data-entry-id="last"]');
    const steps = page.locator(".conversation-steps");
    const editor = page.getByRole("region", { name: "Edit message" });
    const field = editor.getByRole("textbox");
    await first.waitFor();
    await page.locator(".history-line").waitFor({ state: "detached" });
    if (size === "800x600") {
      await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
      assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
    }
    for (const theme of ["dark", "light"] as const) {
      const shot = async (state: string) => {
        const name = "message-edit-" + size + "-" + theme + "-" + state;
        await checkUiBaseline(page, name);
        await page.screenshot({ path: join(out, name + ".png"), animations: "disabled" });
      };
      await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
      await page.locator('html[data-theme="' + theme + '"]').waitFor();
      await page.locator("[data-manager-input]").focus();
      await first.evaluate(el => el.scrollIntoView({ block: "start" }));
      await first.locator(".msg-user-box").hover();
      const edit = first.getByRole("button", { name: "Edit message" });
      await edit.hover();
      await edit.getByRole("tooltip", { name: "Edit message" }).waitFor();
      await checkGap(first, steps);
      await checkGap(last, page.locator(".msg-manager-block").last());
      const geometry = await first.evaluate(el => {
        const bubble = el.querySelector(".msg-user-box")!.getBoundingClientRect();
        const bar = el.querySelector(".message-actions")!;
        const row = bar.getBoundingClientRect();
        const buttons = [...bar.querySelectorAll("button")].map(button => [button.offsetWidth, button.offsetHeight]);
        const tooltip = bar.querySelector('[aria-label="Edit message"] [role="tooltip"]')!.getBoundingClientRect();
        const viewport = el.closest(".conversation-scroll")!.getBoundingClientRect();
        const steps = el.nextElementSibling!.getBoundingClientRect();
        const manager = el.nextElementSibling!.nextElementSibling!.getBoundingClientRect();
        return { gap: steps.top - bubble.bottom, offset: row.top - bubble.bottom, height: row.height,
          clearance: steps.top - row.bottom, right: bubble.right - row.right, replyGap: manager.top - steps.bottom,
          tooltipInside: tooltip.left >= viewport.left && tooltip.right <= viewport.right && tooltip.top >= viewport.top,
          tabular: getComputedStyle(bar.querySelector("time")!).fontVariantNumeric, buttons };
      });
      assert.deepEqual(geometry, { gap: 44, offset: 6, height: 22, clearance: 16, right: 0, replyGap: 8,
        tooltipInside: true, tabular: "tabular-nums", buttons: [[24, 24], [24, 24]] },
      "Keep the action row clear of steps and align the tooltip inside the conversation");
      assert.equal(await page.locator(".message-actions").count(), 1, "Only hovered or focused entries should show actions");
      await shot("hover");
      await edit.click();
      await page.mouse.move(0, 0);
      assert.ok(await field.evaluate(el => document.activeElement === el));
      assert.equal(await field.inputValue(), prompt);
      await editor.getByText("Rewinds 1 subsequent turn").waitFor();
      assert.ok(await editor.evaluate(el => {
        const rect = el.getBoundingClientRect();
        const view = el.closest(".conversation-scroll")!.getBoundingClientRect();
        return rect.width === el.closest(".chat-inner")!.getBoundingClientRect().width && rect.top >= view.top && rect.bottom <= view.bottom
          && el.scrollWidth <= el.clientWidth && [...el.querySelectorAll("button")].every(b => b.scrollWidth <= b.clientWidth);
      }), "Fit the full editor, hint and action buttons inside the chat");
      await shot("editor");
      await field.press("Shift+Enter");
      assert.equal(await field.inputValue(), prompt + "\n");
      const initialHeight = (await field.boundingBox())!.height;
      await field.fill(prompt.repeat(10));
      assert.ok((await field.boundingBox())!.height > initialHeight, "Grow the textarea for multiline edits");
      await field.press("Escape");
      assert.ok(await first.evaluate(el => document.activeElement === el), "Return focus to the message on Escape");
      await last.hover();
      await last.getByRole("button", { name: "Edit message" }).click();
      const remove = editor.getByRole("button", { name: "Remove checklist.md" });
      await remove.waitFor();
      await checkUiBaseline(page, size + " " + theme + " editing with a retained file");
      await editor.getByRole("button", { name: "Send", exact: true }).click();
      const alert = editor.getByRole("alert");
      await alert.waitFor();
      await editor.evaluate(el => el.scrollIntoView({ block: "center" }));
      await page.mouse.move(0, 0);
      assert.ok(await editor.evaluate(el => {
        const box = el.getBoundingClientRect();
        const view = el.closest(".conversation-scroll")!.getBoundingClientRect();
        return box.top >= view.top && box.bottom <= view.bottom && el.scrollWidth <= el.clientWidth;
      }), "Keep the file, error and retry controls visible in the editor after a failed rewind");
      await shot("attachment-error");
      await alert.getByRole("button", { name: "Dismiss edit error" }).click();
      await remove.click();
      await editor.getByRole("button", { name: "Cancel" }).click();
      await last.getByRole("button", { name: "Preview checklist.md" }).waitFor();
      console.log(size, theme, "message actions and inline editing passed", JSON.stringify(geometry));
    }
    await first.hover();
    await first.getByRole("button", { name: "Edit message" }).click();
    await field.fill("Check keyboard navigation again.");
    await field.press("Enter");
    const replacement = page.locator('[data-entry-id="replacement"]');
    await replacement.hover();
    await page.locator(".reply-progress").waitFor();
    await checkGap(replacement, page.locator(".reply-status"));
    await page.locator("[data-manager-input]:focus").waitFor();
    assert.equal(await replacement.getByRole("button", { name: "Edit message" }).count(), 0);
  });
}
