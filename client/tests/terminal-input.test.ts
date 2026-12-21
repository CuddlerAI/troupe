import assert from "node:assert/strict";
import test from "node:test";
import { Terminal } from "@xterm/headless";
import { userInput } from "../src/terminal-input";

function terminal() {
  const term = new Terminal({ cols: 80, rows: 24, allowProposedApi: true });
  const sent: string[] = [];
  userInput(term, bytes => sent.push(Buffer.from(bytes).toString("latin1")));
  return { term, sent, write: (data: string) => new Promise<void>(done => term.write(data, done)) };
}

test("Suppress xterm replies to program probes", async () => {
  const { sent, write } = terminal();
  for (const query of ["\x1b[c", "\x1b[>c", "\x1b[5n", "\x1b[6n", "\x1b[?6n", "\x1b[?25$p", "\x1b[2$p", "\x1b]10;?\x07",
    "\x1b]11;?\x1b\\", "\x1b]4;1;?\x07", "\x1b[18t", "\x1b[>q", "\x1bP$qm\x1b\\", "\x05"])
    await write(query);
  assert.deepEqual(sent, []);
});

test("Forward keystrokes and paste while suppressing subsequent probe replies", async () => {
  const { term, sent, write } = terminal();
  term.input("ls -la\r", true);
  await write("\x1b[c");
  term.input("€", true);
  term.input("\x1b[200~pasted\x1b[201~", true);
  assert.deepEqual(sent, ["ls -la\r", Buffer.from("€").toString("latin1"), "\x1b[200~pasted\x1b[201~"]);
  term.input("not-from-the-user", false);
  assert.equal(sent.length, 3);
});

test("Reject incompatible xterm internals before attaching a responsive terminal", () => {
  assert.throws(() => userInput({ onData: () => ({ dispose() {} }), onBinary: () => ({ dispose() {} }) }, () => {}),
    /cannot distinguish user input from terminal auto-replies/);
});
