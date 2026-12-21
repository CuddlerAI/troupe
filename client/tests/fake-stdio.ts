import { FakeControl } from "./fake-control";

const control = new FakeControl();
const pipe = control.open(bytes => process.stdout.write(bytes), () => process.stdin.destroy());
process.stdin.on("data", chunk => pipe.write(chunk)).on("end", () => pipe.close());
