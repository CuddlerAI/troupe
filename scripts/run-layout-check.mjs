import { spawn } from "node:child_process";
import { basename } from "node:path";

const args = process.argv.slice(2);
const separator = args.indexOf("--");
if (separator < 1) throw Error("Usage: node scripts/run-layout-check.mjs <scripts...> -- [--out directory] [sizes...]");
const queue = args.slice(0, separator);
const layoutArgs = args.slice(separator + 1);
const jobs = Number(process.env.LAYOUT_JOBS ?? 6);
if (!Number.isSafeInteger(jobs) || jobs < 1) throw Error("Set LAYOUT_JOBS to a positive integer.");

const started = performance.now();
const failures = [];
const elapsed = start => ((performance.now() - start) / 1000).toFixed(2) + "s";

async function worker() {
  while (queue.length) {
    const script = queue.shift();
    const start = performance.now();
    const name = basename(script);
    console.log(`[layout] start ${name}`);
    const output = [];
    const child = spawn(process.execPath, [script, ...layoutArgs], { stdio: ["ignore", "pipe", "pipe"] });
    child.stdout.on("data", chunk => output.push(chunk));
    child.stderr.on("data", chunk => output.push(chunk));
    child.on("error", error => output.push(Buffer.from(error.message)));
    const status = await new Promise(resolve => child.on("close", (code, signal) => resolve(signal ?? code)));
    const timing = `[layout] ${name} ${elapsed(start)}`;
    if (status === 0) {
      process.stdout.write(Buffer.concat(output));
      console.log(`${timing} passed`);
    } else {
      failures.push({ name, status, output });
      console.error(`${timing} failed (${status})`);
    }
  }
}

const total = queue.length;
await Promise.all(Array.from({ length: Math.min(jobs, total) }, worker));
console.log(`[layout] total ${elapsed(started)}, ${total - failures.length}/${total} passed`);
for (const { name, status, output } of failures) {
  console.error(`[layout] ${name} failed (${status})`);
  process.stderr.write(Buffer.concat(output));
  process.exitCode = 1;
}
