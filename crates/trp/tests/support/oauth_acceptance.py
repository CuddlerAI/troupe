"""Run the remote OAuth acceptance case with installed Claude and Codex CLIs."""
import base64
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import pty
import re
import secrets
import select
import shutil
import signal
import subprocess
import sys
import threading
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, build_opener


class OAuthService(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, code, body=None, **headers):
        data = json.dumps(body).encode() if body is not None else b""
        self.send_response(code)
        for key, value in headers.items():
            self.send_header(key, value)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        base = self.server.base
        url = urlsplit(self.path)
        if url.path.startswith("/.well-known/oauth-protected-resource"):
            self.reply(200, {"resource": base + "/mcp", "authorization_servers": [base]})
        elif url.path.startswith(("/.well-known/oauth-authorization-server", "/.well-known/openid-configuration")):
            self.reply(200, {"issuer": base, "authorization_endpoint": base + "/authorize",
                             "registration_endpoint": base + "/register", "token_endpoint": base + "/token",
                             "response_types_supported": ["code"], "code_challenge_methods_supported": ["S256"],
                             "grant_types_supported": ["authorization_code"], "token_endpoint_auth_methods_supported": ["none"]})
        elif url.path == "/authorize":
            params = parse_qs(url.query)
            if params.get("code_challenge_method") != ["S256"]:
                return self.reply(400)
            code = secrets.token_urlsafe()
            self.server.challenges[code] = params["code_challenge"][0]
            query = urlencode({"state": params["state"][0], "code": code})
            self.reply(302, Location=params["redirect_uri"][0] + "?" + query)
        else:
            self.reply(404)

    def do_POST(self):
        data = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.path == "/register":
            self.reply(201, {"client_id": "fixture", "redirect_uris": json.loads(data)["redirect_uris"],
                             "token_endpoint_auth_method": "none"})
        elif self.path == "/token":
            form = parse_qs(data.decode())
            expected = self.server.challenges.pop(form["code"][0], None)
            digest = hashlib.sha256(form["code_verifier"][0].encode()).digest()
            if expected != base64.urlsafe_b64encode(digest).rstrip(b"=").decode():
                return self.reply(400, {"error": "invalid_grant"})
            self.server.exchanges += 1
            self.reply(200, {"access_token": "fixture-token", "token_type": "Bearer", "expires_in": 3600})
        else:
            self.reply(401, **{"WWW-Authenticate": f'Bearer resource_metadata="{self.server.base}/.well-known/oauth-protected-resource/mcp"'})


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def paste_callback(base, argv):
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(argv[0], argv)
    output = b""
    pattern = re.compile(re.escape(base.encode()) + rb"/authorize\?[^\s\x1b\x07\"']+")
    deadline = time.monotonic() + 40
    pasted = False
    try:
        while time.monotonic() < deadline:
            if not select.select([fd], [], [], 1)[0]:
                continue
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            output += chunk
            match = pattern.search(re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", output))
            if match and not pasted:
                try:
                    build_opener(ProxyHandler({}), NoRedirect()).open(match[0].decode())
                except HTTPError as redirect:
                    if redirect.code != 302:
                        raise
                    time.sleep(0.5)
                    os.write(fd, (redirect.headers["Location"] + "\r").encode())
                    pasted = True
        else:
            os.kill(pid, signal.SIGTERM)
        _, status = os.waitpid(pid, 0)
        return os.waitstatus_to_exitcode(status) if pasted else 1
    finally:
        os.close(fd)


def run():
    with ThreadingHTTPServer(("127.0.0.1", 0), OAuthService) as service:
        service.base = f"http://127.0.0.1:{service.server_port}"
        service.exchanges = 0
        service.challenges = {}
        threading.Thread(target=service.serve_forever, daemon=True).start()
        env = dict(os.environ, TRP_TEST_OAUTH_URL=service.base)
        for cli in ("claude", "codex"):
            env["TRP_TEST_" + cli.upper()] = shutil.which(cli) or sys.exit(f"Cannot find {cli}")
        try:
            subprocess.run(["cargo", "test", "--locked", "-p", "trp", "--test", "session",
                            "real_clis_complete", "--", "--ignored", "--nocapture"], env=env, check=True)
            if service.exchanges != 2:
                raise AssertionError(f"expected two PKCE exchanges, received {service.exchanges}")
            print("Local OAuth service: 2 successful PKCE token exchanges", flush=True)
        finally:
            service.shutdown()


if __name__ == "__main__":
    if len(sys.argv) > 1:
        sys.exit(paste_callback(sys.argv[1], sys.argv[2:]))
    run()
