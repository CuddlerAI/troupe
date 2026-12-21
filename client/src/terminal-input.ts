interface Disposable { dispose(): void }
interface InputSource {
  onData(listener: (data: string) => void): Disposable;
  onBinary(listener: (data: string) => void): Disposable;
}
interface Internals {
  _core?: { coreService?: { onUserInput?: (listener: () => void) => Disposable } };
}

const encoder = new TextEncoder();

export function userInput(terminal: InputSource, send: (bytes: Uint8Array) => void): Disposable {
  const typed = (terminal as InputSource & Internals)._core?.coreService?.onUserInput;
  if (typeof typed !== "function") throw Error("This xterm version cannot distinguish user input from terminal auto-replies");
  let user = false;
  const parts = [
    typed(() => { user = true; }),
    terminal.onData(data => {
      if (!user) return;
      user = false;
      send(encoder.encode(data));
    }),
    terminal.onBinary(data => send(Uint8Array.from(data, char => char.charCodeAt(0) & 255))),
  ];
  return { dispose: () => parts.forEach(part => part.dispose()) };
}
