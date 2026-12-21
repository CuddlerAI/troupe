# SSH stdio multiplexing protocol V1

The client main process starts `ssh -o BatchMode=yes <control-plane-machine> trp control connect`. Binary frames travel over stdin and stdout. SSH stderr carries diagnostics. Channel 0 is available immediately for bidirectional JSON-RPC 2.0. The control plane allocates increasing nonzero u32 channel numbers for desktop relays without reuse within a connection. OPEN has an empty payload. It permits the desktop to run only `herdr-core connect` with fixed local arguments. The session comes from the desktop's `TROUPE_HC_SESSION` and defaults to `troupe`.

The first request on channel 0 is `client.hello`. Its stable `clientId` binds this connection to a desktop. Call `control.info` to compare contract and control plane versions before subscribing to events or opening relay channels. Disconnecting invalidates the binding.

## Frame header

A fixed 12-byte header precedes exactly `length` payload bytes. Multibyte integers use network byte order without padding. Buffer a whole header and validate the length before reading the entire payload. A stdio read or write may cross frame boundaries.

| Offset | Bytes | Field | V1 value |
|---|---|---|---|
| 0 | 1 | version | 0x01 |
| 1 | 1 | kind | See frame types below |
| 2 | 1 | flags | END (0x01) for RPC, KEY (0x02) for keyboard input in RPC or STDIN. All other bits are zero. |
| 3 | 1 | reserved | 0 |
| 4 | 4 | channel | u32, zero or an allocated relay channel |
| 8 | 4 | length | u32 payload length in bytes, maximum 16,384 |

## Frame types and directions

| kind | Name | Channel and direction | Payload and semantics |
|---|---|---|---|
| 0x00 | RPC | 0, bidirectional | Contiguous fragments of a UTF-8 JSON message, 1–16,384 bytes each. Set END on each message's final fragment. Finish each message before starting another in the same direction. Check the cumulative limit of 16 MiB (16,777,216 bytes) before appending each fragment. Decode only complete messages. |
| 0x01 | OPEN | Nonzero, control plane → desktop | Empty. Open the channel and launch the fixed hc child process. |
| 0x02 | STDIN | Nonzero, control plane → desktop | Write 1–16,384 bytes unchanged to child stdin. Preserve KEY on client-marked keyboard input. |
| 0x03 | STDOUT | Nonzero, desktop → control plane | 1–16,384 raw stdout bytes. |
| 0x04 | STDERR | Nonzero, desktop → control plane | 1–16,384 raw stderr bytes, delivered separately from stdout. |
| 0x05 | EOF | Nonzero, control plane → desktop | Empty. Close child stdin after delivering earlier STDIN. Output can continue. |
| 0x06 | EXIT | Nonzero, desktop → control plane | Exactly four bytes, a u32 status from 0 to 255. Send the normal exit code, 128 plus signal number, or 255 for launch or connection failure. Send once after both output streams drain. |
| 0x07 | CLOSE | Nonzero, bidirectional | Empty. Cancel or acknowledge EXIT and close the entire relay channel. |
| 0x08 | CREDIT | Any, bidirectional | Exactly four bytes, a positive u32 granting the peer this many more payload bytes on the channel in the corresponding direction. |

Keyboard input `A` on channel 7 encodes as `01 02 02 00 00 00 00 07 00 00 00 01 41`. Returning 4,096 bytes of credit on that channel encodes as `01 08 00 00 00 00 00 07 00 00 00 04 00 00 10 00`.

## Flow control and ordering

**Windows.** Each direction starts with 65,536 bytes of implicit credit on channel 0 at connection time and on each relay at OPEN. RPC, STDIN, STDOUT and STDERR consume their payload length, excluding headers. STDOUT and STDERR share the desktop-to-control-plane window on a channel. Split frames or wait for CREDIT when credit runs low. Other channels continue independently.

**Returning credit.** Return credit only after downstream delivery. RPC fragments qualify once handed to the assembler so messages larger than a window can complete. Coalesce CREDIT at 16,384 consumed bytes and flush smaller amounts within 10 ms. Unconsumed data maintains backpressure. Control frames cost no credit. The balance must remain within 0–65,536.

**Keyboard input.** The client sets KEY on frames carrying user keystrokes, including applicable channel 0 RPC frames. Preserve KEY when forwarding such input to relay STDIN. Send ordinary hc relay streams as ordinary data. The control plane must never infer keyboard origin from content. Direct desktop hc input follows hc's own route.

**Scheduling.** Select again after each frame. Prioritize ready OPEN, EOF, EXIT, CLOSE and CREDIT frames, then KEY input and channel 0 RPC, then ordinary relay data. Rotate among writable channels at each priority and alternate keyboard and RPC traffic. Skip blocked channels. Byte order within each stream takes precedence. EOF follows all earlier STDIN, EXIT follows pending output and KEY follows earlier input bytes.

The desktop schedules the next frame after the write callback for SSH stdin. Frames already buffered by SSH or the operating system are outside its queue. The control plane prioritizes control frames, then channel 0 RPC, then relay traffic. It queues relay STDIN and EOF in production order once credit is available and rotates among channels. With one saturated relay, other frames on the same connection may wait behind about one window (65,536 bytes). Approximate queue time is window size divided by uplink throughput, about 62 ms at 1 MiB/s and less at higher round-trip latency. Saturated channels contribute cumulatively.

**Shutdown.** On normal exit the desktop drains output and sends EXIT. The control plane replies with CLOSE and both sides release the channel. Either side can cancel immediately with CLOSE, discarding queued data. The desktop terminates and reaps the entire child process group. Cancellation requires no acknowledgment. Treat crossing CLOSE frames and valid in-flight frames for released channels as already handled.

Disconnect on protocol errors including a version other than 1, RPC over 16 MiB, EXIT above 255, repeated OPEN, unopened channel, wrong direction, input after EOF, invalid length, unknown kind or flag, or excess credit. A single launch failure may supply STDERR diagnostics followed by EXIT 255. On SSH authentication failure, STDERR and the UI explain how to configure keys for the target and verify unattended login with `ssh -o BatchMode=yes <host>`. Never forward raw SSH output containing `Permission denied (publickey` to users.

**Disconnects.** At end of stdio, including EOF mid-frame, release all channels and reap relay child groups on the desktop. Reconnect with a fresh numbering space. The control plane initiates hc `machine.connect`. The desktop hc core and its Role terminals continue independently.

## Control plane relay

After `machine.create` registers `{"kind":"desktop","clientId":…}`, the control plane adds the desktop to local hc with `hc machine add --via '<absolute-trp-path> control relay <data-directory> <Machine-ID>' --name desk-<short-id> --session <control-plane-hc-session>`. The short ID is the first 12 characters after removing `machine:`. The control plane hc session comes from `TROUPE_HC_SESSION` and defaults to `troupe`. On each connection hc appends the remote command line as the final argument.

- `trp control relay` connects to `relay.sock` (0600) in the control plane data directory and writes one JSON line `{"machine":<Machine-ID>,"line":<command-from-hc>}`. It then sends STDIN and EOF and receives STDOUT, STDERR and EXIT on local channel 0 using the frame format above. The local socket provides its own backpressure without credits.
- The control plane accepts only the exact hc 0.1.22 command line that launches `HC_SESSION=<control-plane-hc-session> herdr-core connect`. Reject anything else with a STDERR explanation and EXIT 255 before sending OPEN. Omit `Permission denied (publickey` from rejection and failure messages.
- A disconnected desktop or deleted Machine also returns EXIT 255. Relay failures such as an unreachable `relay.sock` or control plane disconnect exit with 255. Normal exit uses the desktop's EXIT status.
- On accepting the socket the control plane allocates a channel on the current desktop connection and sends OPEN. An early relay exit closes the socket and triggers CLOSE. A desktop CLOSE causes the control plane to supply a diagnostic and the relay to exit with 255.
- Relays become available after `client.hello` and `control.info`. For registered desktops, the control plane calls `machine.connect` once in the background without waiting for hc's redial interval.
- When a new connection takes over the same `clientId`, the control plane closes the old relay channels with CLOSE. Relays exit with 255 and hc reconnects through the new connection. If the new connection drops first, restore the old connection and proactively reconnect.
- Removing a desktop Machine sends CLOSE to all its relay channels. Relays report "Desktop Machine removed" and exit with 255.
- Invalid `trp control relay` arguments also exit with 255.
