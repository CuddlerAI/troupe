import assert from "node:assert/strict";
import { act } from "react";

export function confirmationDialog() {
  const dialog = document.body.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]");
  assert.ok(dialog, "Expected an open confirmation dialog");
  return dialog;
}

export async function answerConfirmation(accept: boolean) {
  const choice = confirmationDialog().querySelector<HTMLButtonElement>(accept ? ".modal-foot button:last-child" : ".modal-foot button:first-child");
  assert.ok(choice && !choice.disabled);
  await act(async () => choice.click());
}
