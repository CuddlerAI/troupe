import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";

export async function checkWindowDialogs(page: Page, size: string, out: string) {
  const overlaps: string[] = [];
  async function inspect(name: string, dialog: Locator, closeButton: string) {
    await dialog.waitFor();
    assert.ok(await dialog.evaluate(el => el.matches("dialog:modal")),
      name + " must use showModal() so the browser makes background controls inert");
    const box = (await dialog.boundingBox())!;
    const viewport = page.viewportSize()!;
    if (box.y < 44) overlaps.push(name + " starts at y=" + box.y);
    assert.ok(box.x >= 0 && box.x + box.width <= viewport.width && box.y + box.height <= viewport.height,
      name + " must fit between the window controls and the viewport edges; cap the dialog height and scroll its body");
    const body = dialog.locator(".ob-scroll, .modal-body");
    const fits = await body.evaluate(el => {
      const overflow = el.scrollHeight > el.clientHeight + 1;
      el.scrollTop = el.scrollHeight;
      const fits = el.clientHeight > 0 && el.scrollWidth <= el.clientWidth + 1 &&
        (!overflow || (getComputedStyle(el).overflowY === "auto" && el.scrollHeight - el.clientHeight - el.scrollTop <= 1));
      el.scrollTop = 0;
      return fits;
    });
    assert.ok(fits, name + " fields must be reachable; allow the body to shrink and scroll inside the dialog");
    for (const button of await dialog.locator(".modal-head button, .ob-footer button, .modal-foot button").all()) {
      const rect = (await button.boundingBox())!;
      assert.ok(rect.x >= box.x && rect.x + rect.width <= box.x + box.width && rect.y >= box.y && rect.y + rect.height <= box.y + box.height,
        name + " actions must stay inside the dialog; keep its header and footer outside the scrolling body");
    }
    if (size === "800x600") await page.screenshot({ path: join(out, "window-macos-dialog-" + name + "-" + size + ".png") });
    await dialog.getByRole("button", { name: closeButton, exact: true }).click();
    await dialog.waitFor({ state: "hidden" });
  }

  await page.getByRole("button", { name: /Setup guide/ }).click();
  const guide = page.locator(".ob-dialog");
  await guide.getByRole("button", { name: "Step 2: Create Project & Team" }).click();
  await inspect("onboarding", guide, "Set up later");
  await page.locator(".tree-project-row").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Edit project settings..." }).click();
  const edit = page.getByRole("dialog", { name: "Edit project settings" });
  await edit.waitFor();
  await page.evaluate(() => (window as any).setWindowFullScreen(true));
  await page.locator(".shell.has-traffic-lights").waitFor({ state: "hidden" });
  const fullScreen = (await edit.boundingBox())!;
  assert.ok(Math.abs(fullScreen.y * 2 + fullScreen.height - page.viewportSize()!.height) <= 1,
    "Center dialogs in full screen; reserve the title bar only while the macOS window controls are visible");
  await page.evaluate(() => (window as any).setWindowFullScreen(false));
  await page.locator(".shell.has-traffic-lights").waitFor();
  await inspect("edit-project", edit, "Cancel");
  const newTaskTrigger = page.locator('button[aria-label="New task in Troupe"]');
  await newTaskTrigger.click();
  const newTask = page.getByRole("dialog", { name: /^New task for / });
  const stillInDialog = () => newTask.evaluate(el => el.contains(document.activeElement));
  assert.ok(await newTask.locator("#new-task-name").evaluate(el => document.activeElement === el),
    "Focus the task name when the New task dialog opens");
  const taskName = newTask.getByLabel("Task name");
  await taskName.fill("Keep this draft");
  const field = (await taskName.boundingBox())!;
  const middle = field.y + field.height / 2;
  await page.mouse.move(field.x + field.width - 8, middle);
  await page.mouse.down();
  await page.mouse.move(1, middle, { steps: 8 });
  await page.mouse.up();
  assert.ok(await newTask.isVisible(), "Keep the task open when a text selection ends on the backdrop");
  assert.equal(await taskName.inputValue(), "Keep this draft");
  assert.ok(await taskName.evaluate((el: HTMLInputElement) => el.selectionStart !== el.selectionEnd),
    "Exercise a text selection across the dialog boundary");
  await newTaskTrigger.focus();
  assert.ok(await stillInDialog(), "Keep background buttons inert until New task closes");
  for (const key of ["Tab", "Shift+Tab"]) {
    const boundaryButton = newTask.getByRole("button", { name: key === "Tab" ? "Create task" : "Close", exact: true });
    await boundaryButton.focus();
    await page.keyboard.press(key);
    if (await page.evaluate(() => document.activeElement === document.body)) await page.keyboard.press(key);
    assert.ok(await stillInDialog(), key + " must return to the dialog without entering the workspace");
  }
  await inspect("new-task", newTask, "Cancel");
  assert.ok(await newTaskTrigger.evaluate(el => document.activeElement === el), "Return focus to the New task trigger on close");
  await page.getByRole("button", { name: "New project", exact: true }).click();
  await inspect("new-project", page.getByRole("dialog", { name: "Create Project & Team" }), "Cancel");
  await page.getByRole("button", { name: "Control plane connection" }).click();
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: undefined }));
  const copy = page.getByRole("button", { name: "Copy pairing code" });
  await copy.click();
  await page.getByRole("textbox", { name: "Text to copy" }).waitFor();
  await copy.click();
  await page.getByRole("textbox", { name: "Text to copy" }).nth(1).waitFor();
  await page.evaluate(() => Reflect.deleteProperty(navigator, "clipboard"));
  await page.getByRole("button", { name: "Manage connections..." }).click();
  const manage = page.getByRole("dialog", { name: "Manage connections" });
  assert.ok(await manage.evaluate(el => el.parentElement === document.body), "Exercise the dialog portalled outside the workspace");
  const clipboardErrors = manage.getByRole("alert").filter({ hasText: "Clipboard unavailable" });
  assert.equal(await clipboardErrors.count(), 2);
  assert.ok(await clipboardErrors.first().getByRole("textbox").inputValue(), "Keep the pairing code selectable after opening a modal");
  await clipboardErrors.first().getByRole("button", { name: "Dismiss notification" }).click();
  await clipboardErrors.nth(1).waitFor({ state: "detached" });
  await page.keyboard.press("Escape");
  await manage.waitFor({ state: "detached" });
  const remainingError = page.getByRole("alert").filter({ hasText: "Clipboard unavailable" });
  assert.ok(await remainingError.isVisible(), "Keep the remaining error visible when the dialog unmounts");
  await remainingError.getByRole("button", { name: "Dismiss notification" }).click();
  await remainingError.waitFor({ state: "detached" });
  await page.getByRole("button", { name: "Control plane connection" }).click();
  await page.getByRole("button", { name: "Manage connections..." }).click();
  await manage.getByRole("tab", { name: "SSH config" }).click();
  await manage.getByRole("button", { name: "Connect to host-15", exact: true }).waitFor({ state: "attached" });
  await inspect("manage-connections", manage, "Close");
  assert.deepEqual(overlaps, [],
    "Reserve the top 44px for macOS window controls in overlays and native dialogs, including dialogs portalled to document.body");
  console.log(size + " passed macOS window clearance, scrolling and actions in five dialogs");
  console.log(size + " kept the task draft after a backdrop drag and the remaining notification after dialog unmount");
}
