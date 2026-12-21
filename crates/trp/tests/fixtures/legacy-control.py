import fcntl
import json
import os
from pathlib import Path
import socket
import struct

data = Path(os.environ["TROUPE_DATA_DIR"])
with (data / "control.lock").open("a") as lock, socket.socket(socket.AF_UNIX) as listener:
    fcntl.flock(lock, fcntl.LOCK_EX)
    listener.bind(str(data / "control.sock"))
    listener.listen()
    while True:
        client, _ = listener.accept()
        with client, client.makefile("rb") as incoming:
            while header := incoming.read(12):
                version, kind, flags, _, channel, length = struct.unpack(">BBBBII", header)
                payload = incoming.read(length)
                if kind == 8:
                    continue
                assert (version, kind, flags, channel) == (1, 0, 1, 0)
                request = json.loads(payload)
                assert request["method"] in {"client.hello", "control.info"}
                result = None if request["method"] == "client.hello" else {
                    "controlVersion": "0.1.0", "contractVersion": "legacy"
                }
                reply = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()
                client.sendall(struct.pack(">BBBBII", 1, 0, 1, 0, 0, len(reply)) + reply)
