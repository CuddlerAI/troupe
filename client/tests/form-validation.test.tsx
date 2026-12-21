import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { gitBranchError, requiredPath, requiredText, useFormValidation } from "../src/form-validation";
import { fill } from "./org-dom";

test("required fields reject whitespace and accept nonempty names and paths", () => {
  for (const rule of [requiredText, requiredPath]) {
    assert.equal(rule("", "Required"), "Required");
    assert.equal(rule(" \t ", "Required"), "Required");
    assert.equal(rule(" /repo with spaces ", "Required"), undefined);
  }
});

test("repository paths reject embedded and trailing control characters", () => {
  for (const value of ["/repo\0name", "/repo\tname", "/repo\n", "\r/repo", "/repo\x7f", "/repo\u0085"]) {
    assert.match(requiredPath(value, "Choose a folder.") ?? "", /control characters/);
  }
});

test("an optional integration branch may be empty but rejects whitespace as a malformed ref", () => {
  const optional = { required: false };
  const malformed = "Enter a valid Git branch name, such as main or feature/my-branch.";
  assert.equal(gitBranchError("", optional), undefined);
  assert.equal(gitBranchError("   ", optional), malformed);
  assert.equal(gitBranchError("feat..topic", optional), malformed);
  assert.equal(gitBranchError("feat/eng-112", optional), undefined);
  for (const empty of ["", "   "]) assert.equal(gitBranchError(empty), "Enter an integration branch.");
});

test("integration branch validation rejects invalid Git refs and accepts nested branch names", () => {
  for (const ref of ["main", "release/next", "feat/eng-112", "v1.2.3", "release/café", "one@two"]) {
    assert.equal(gitBranchError(ref), undefined, ref);
  }
  for (const ref of ["", " ", " main", "main ", "a b", "a\tb", "a\0b", "x\x7fy", "@", "HEAD", "-topic", "a..b", "a~b",
    "a^b", "a:b", "a?b", "a*b", "a[b", "a\\b", "a@{b", "/topic", "topic/", "a//b", ".topic", "a/.hidden",
    "topic.", "a.lock", "a/b.lock", "a.lock/b"]) {
    assert.ok(gitBranchError(ref), JSON.stringify(ref));
  }
});

test("validation preserves field descriptions and stable ids and focuses the first error in document order", async t => {
  function Form() {
    const [name, setName] = useState("");
    const validation = useFormValidation({ path: "Choose a path.", name: requiredText(name, "Enter a name.") });
    return <form noValidate onSubmit={event => { event.preventDefault(); validation.validate(event.currentTarget); }}>
      <span id="name-help">Use a short name.</span>
      <input {...validation.field("name", "name-help")} value={name} onChange={event => setName(event.currentTarget.value)} />
      {validation.error("name") && <span id={validation.errorId("name")}>{validation.error("name")}</span>}
      <input {...validation.field("path")} />
      {validation.error("path") && <span id={validation.errorId("path")}>{validation.error("path")}</span>}
      <button>Save</button>
    </form>;
  }
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  await act(async () => root.render(<Form />));
  const [name, path] = view.querySelectorAll("input");
  const submit = view.querySelector("button")!;
  assert.equal(name.getAttribute("aria-describedby"), "name-help");
  assert.equal(view.querySelector("[aria-invalid]"), null);
  assert.equal(view.querySelector("[data-invalid]"), null);
  await act(async () => { name.focus(); path.focus(); });
  const [help, nameError] = name.getAttribute("aria-describedby")!.split(" ");
  assert.equal(help, "name-help");
  assert.equal(name.dataset.invalid, "true");
  assert.equal(document.getElementById(nameError)?.textContent, "Enter a name.");
  assert.equal(path.hasAttribute("aria-invalid"), false);
  await fill(name, "Working");
  assert.equal(name.getAttribute("aria-describedby"), "name-help");
  assert.equal(name.hasAttribute("aria-invalid"), false);
  assert.equal(name.hasAttribute("data-invalid"), false);
  await fill(name, "");
  assert.equal(name.getAttribute("aria-describedby"), `name-help ${nameError}`);
  await act(async () => submit.click());
  assert.equal(document.activeElement, name);
  assert.equal(view.querySelectorAll('[aria-invalid="true"]').length, 2);
  const pathId = path.getAttribute("aria-describedby")!;
  assert.notEqual(nameError, pathId);
  assert.equal(document.getElementById(pathId)?.textContent, "Choose a path.");
  await fill(name, "Ready");
  await act(async () => submit.click());
  assert.equal(document.activeElement, path);
});
