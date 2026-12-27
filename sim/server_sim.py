#!/usr/bin/env python3
"""Stand-in for feed.oceania.watch in the Linux install tests (test only, standard library only).

HTTPS + WebSocket on one port, with a certificate from the test CA:
  POST /api/link/start, /api/link/poll   linking with a code, as server/portal/src/link_flow.rs
                                         answers (same JSON, same error strings), interval 5 s
  POST /test/approve                     the tests' stand-in for the owner pressing Link (or Deny)
                                         on the website: {user_code, account, replace?, deny?}
  GET  /feed/beast  (WebSocket)          needs `Authorization: Bearer <token>` of a linked feeder
  GET  /feed/mlat   (WebSocket)          same sign-in; records the MLAT handshake line, then
                                         closes with 4006 (no location set), or, once the tests
                                         "set the location" (a file location-<uuid> under --state),
                                         answers like mlat-server and sends one stats message
Everything is recorded under --state: accounts.json, connections.jsonl (link starts with their
kind, software and replace_uuid; feed connections with path, token, user agent, status; MLAT
handshakes as oceania-feeder sent them), device-codes.txt (every device code handed out, so the tests
can check none is ever shown or logged) and beast-<uuid>.bin (the binary payloads received,
concatenated).

  server_sim.py --cert server.pem --key server.key --listen 127.0.0.1:8443 --state /var/lib/tl-standin
  server_sim.py approve --code BCDF-GHJK --account alice [--replace] [--deny]   (what the tests run)
"""
import argparse
import base64
import hashlib
import json
import os
import secrets
import socket
import socketserver
import ssl
import struct
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid

GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
LOCK = threading.Lock()
ARGS = CTX = None  # set in main()
# As server/portal/src/link_flow.rs.
ALPHABET = "BCDFGHJKLMNPQRSTVWXZ23456789"
LIFETIME = 3600
INTERVAL = 5
SLOW_INTERVAL = INTERVAL + 5
MIN_POLL_GAP = INTERVAL - 1
# Open link requests by device code: user_code (no dash), kind, software, replace_uuid,
# expires, last_poll, status (pending/approved/denied), and once approved feeder and name.
LINKS = {}
TEST_CA = "/usr/local/share/oceania-feeder-test/ca.pem"


def state_path(name):
    return os.path.join(ARGS.state, name)


def load_accounts():
    try:
        with open(state_path("accounts.json")) as f:
            return json.load(f)
    except FileNotFoundError:
        return {}


def save_accounts(accounts):
    tmp = state_path("accounts.json.tmp")
    with open(tmp, "w") as f:
        json.dump(accounts, f)
    os.replace(tmp, state_path("accounts.json"))


def record(event):
    with LOCK, open(state_path("connections.jsonl"), "a") as f:
        f.write(json.dumps(event) + "\n")


def read_request(rf):
    line = rf.readline(8192).decode("latin-1").rstrip("\r\n")
    if not line:
        return None
    method, path, _ = line.split(" ", 2)
    headers = {}
    while True:
        h = rf.readline(8192).decode("latin-1").rstrip("\r\n")
        if not h:
            break
        k, _, v = h.partition(":")
        headers[k.strip().lower()] = v.strip()
    body = b""
    n = int(headers.get("content-length", "0") or 0)
    if n:
        body = rf.read(n)
    return method, path, headers, body


def respond(wf, status, reason, obj=None):
    body = json.dumps(obj).encode() if obj is not None else b""
    head = f"HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n"
    wf.write(head.encode() + body)
    wf.flush()


def poll_error(error, interval=None):
    body = {"error": error}
    if interval is not None:
        body["interval"] = interval
    return 400, "Bad Request", body


def link_start(body):
    try:
        req = json.loads(body or b"{}")
        kind, software = req["feeder_kind"], req["software"]
        replace = req.get("replace_uuid")
    except (ValueError, KeyError, TypeError):
        return 400, "Bad Request", {"error": "invalid request"}
    if kind not in ("linux", "windows"):
        return 400, "Bad Request", {"error": "feeder_kind must be linux or windows", "field": "feeder_kind"}
    if not isinstance(software, str) or not software.strip() or len(software) > 64:
        return 400, "Bad Request", {"error": "software must be 1 to 64 printable characters", "field": "software"}
    device_code = secrets.token_urlsafe(32)
    code = "".join(secrets.choice(ALPHABET) for _ in range(8))
    shown = f"{code[:4]}-{code[4:]}"
    with LOCK:
        LINKS[device_code] = {"user_code": code, "kind": kind, "software": software, "replace_uuid": replace,
                              "expires": time.monotonic() + LIFETIME, "last_poll": None, "status": "pending"}
        with open(state_path("device-codes.txt"), "a") as f:
            f.write(device_code + "\n")
    record({"event": "link_start", "feeder_kind": kind, "software": software, "replace_uuid": replace})
    uri = f"https://{ARGS.link_host}/link"
    return 200, "OK", {"device_code": device_code, "user_code": shown, "verification_uri": uri,
                       "verification_uri_complete": f"{uri}?code={shown}", "expires_in": LIFETIME,
                       "interval": INTERVAL}


def link_poll(body):
    try:
        device_code = json.loads(body or b"{}")["device_code"]
    except (ValueError, KeyError, TypeError):
        return 400, "Bad Request", {"error": "invalid request"}
    now = time.monotonic()
    with LOCK:
        r = LINKS.get(device_code)
        if r is None or r["expires"] <= now:
            return poll_error("expired_token")
        if r["status"] == "denied":
            return poll_error("access_denied")
        approved = r["status"] == "approved"
        if approved:
            del LINKS[device_code]  # handed out once
        else:
            too_fast = r["last_poll"] is not None and now - r["last_poll"] < MIN_POLL_GAP
            r["last_poll"] = now
    if approved:
        record({"event": "link_collected", "uuid": r["feeder"]})
        return 200, "OK", {"feeder_uuid": r["feeder"], "feeder_token": r["token"], "feeder_name": r["name"]}
    return poll_error("slow_down", SLOW_INTERVAL) if too_fast else poll_error("authorization_pending", INTERVAL)


def link_approve(body):
    """The owner on the website: Link as a new feeder, or Replace the one the request names, or Deny."""
    req = json.loads(body or b"{}")
    code = req.get("user_code", "").replace("-", "").upper()
    user = req.get("account", "")
    with LOCK:
        found = [(d, r) for d, r in LINKS.items() if r["user_code"] == code and r["status"] == "pending"
                 and r["expires"] > time.monotonic()]
        if not found or not user:
            return 404, "Not Found", {"error": "no such code"}
        _, r = found[0]
        if req.get("deny"):
            r["status"] = "denied"
            return 200, "OK", {"denied": True}
        accounts = load_accounts()
        a = accounts.setdefault(user, {"feeders": []})
        if req.get("replace"):
            feeder = next((f for f in a["feeders"] if f["uuid"] == r["replace_uuid"]), None)
            if feeder is None:
                return 404, "Not Found", {"error": "nothing to replace in this account"}
        else:
            n = sum(1 for f in a["feeders"] if f["name"].startswith("Linux feeder")) + 1
            feeder = {"uuid": str(uuid.uuid4()), "name": f"Linux feeder {n}"}
            a["feeders"].append(feeder)
        feeder["token"] = "adsbfeed_" + secrets.token_urlsafe(32)  # the old one stops working
        save_accounts(accounts)
        r.update(status="approved", feeder=feeder["uuid"], name=feeder["name"], token=feeder["token"])
    record({"event": "link_approved", "account": user, "uuid": feeder["uuid"], "replace": bool(req.get("replace"))})
    return 200, "OK", {"feeder_uuid": feeder["uuid"]}


def feeder_for(token):
    for a in load_accounts().values():
        for f in a["feeders"]:
            if f.get("token") == token:
                return f
    return None


def ws_frames(rf, wf):
    """Yields (opcode, payload); answers pings; ends on close."""
    while True:
        h = rf.read(2)
        if len(h) < 2:
            return
        op, ln = h[0] & 0x0F, h[1] & 0x7F
        masked = h[1] & 0x80
        if ln == 126:
            ln = struct.unpack(">H", rf.read(2))[0]
        elif ln == 127:
            ln = struct.unpack(">Q", rf.read(8))[0]
        mask = rf.read(4) if masked else b"\0\0\0\0"
        data = bytearray(rf.read(ln))
        for i in range(len(data)):
            data[i] ^= mask[i % 4]
        if op == 9:
            send_frame(wf, 10, bytes(data))
        elif op == 8:
            send_frame(wf, 8, bytes(data[:2]) or struct.pack(">H", 1000))
            return
        else:
            yield op, bytes(data)


def send_frame(wf, op, data):
    n = len(data)
    head = bytes([0x80 | op]) + (bytes([n]) if n < 126 else bytes([126]) + struct.pack(">H", n))
    wf.write(head + data)
    wf.flush()


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        try:
            req = read_request(self.rfile)
        except (ssl.SSLError, ConnectionError, ValueError):
            return
        if req is None:
            return
        method, path, headers, body = req
        if method == "POST" and path == "/api/link/start":
            respond(self.wfile, *link_start(body))
            return
        if method == "POST" and path == "/api/link/poll":
            respond(self.wfile, *link_poll(body))
            return
        if method == "POST" and path == "/test/approve" and headers.get("x-test") == "approve":
            respond(self.wfile, *link_approve(body))
            return
        if path not in ("/feed/beast", "/feed/mlat") or headers.get("upgrade", "").lower() != "websocket":
            respond(self.wfile, 404, "Not Found", {"error": "not found"})
            return
        auth = headers.get("authorization", "")
        token = auth[7:] if auth.startswith("Bearer ") else ""
        with LOCK:
            feeder = feeder_for(token)
        ev = {"event": "feed", "path": path, "token": token, "user_agent": headers.get("user-agent", "")}
        if feeder is None:
            record(dict(ev, status=401))
            respond(self.wfile, 401, "Unauthorized", {"error": "bad token"})
            return
        accept = base64.b64encode(hashlib.sha1((headers["sec-websocket-key"] + GUID).encode()).digest()).decode()
        self.wfile.write(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                          f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode())
        self.wfile.flush()
        record(dict(ev, status=101, uuid=feeder["uuid"]))
        if path == "/feed/mlat":
            try:
                self.mlat(feeder)
            except (ssl.SSLError, ConnectionError, OSError, struct.error):
                pass
            record({"event": "closed", "path": path, "uuid": feeder["uuid"]})
            return
        out = state_path(f"beast-{feeder['uuid']}.bin")
        text = 0
        try:
            for op, data in ws_frames(self.rfile, self.wfile):
                if op == 2:
                    with LOCK, open(out, "ab") as f:
                        f.write(data)
                elif op == 1:
                    text += 1
        except (ssl.SSLError, ConnectionError, OSError, struct.error):
            pass
        record({"event": "closed", "uuid": feeder["uuid"], "text_messages": text})

    def mlat(self, feeder):
        """As the portal's MLAT bridge: the first line is the client's JSON handshake."""
        frames = ws_frames(self.rfile, self.wfile)
        line = b""
        for _, data in frames:
            line += data
            if b"\n" in line or len(line) > 4096:
                break
        try:
            handshake = json.loads(line.split(b"\n", 1)[0])
        except ValueError:
            handshake = None
        record({"event": "mlat_handshake", "uuid": feeder["uuid"], "handshake": handshake})
        if not isinstance(handshake, dict) or handshake.get("uuid") != feeder["uuid"]:
            send_frame(self.wfile, 8, struct.pack(">H", 1008) + b"mlat uuid is not this token's feeder")
            return
        if not os.path.exists(state_path(f"location-{feeder['uuid']}")):
            send_frame(self.wfile, 8, struct.pack(">H", 4006) + b"set this feeder's location on the website")
            return
        # A location is set: answer as mlat-server does, then one stats message.
        answer = {"compress": "none", "reconnect_in": 10, "selective_traffic": True, "heartbeat": True,
                  "return_results": False, "motd": "test stand-in"}
        send_frame(self.wfile, 2, json.dumps(answer).encode() + b"\n")
        stats = {"stats": {"peer_count": 3, "outlier_percent": 0.5, "bad_sync_timeout": 0}}
        send_frame(self.wfile, 2, json.dumps(stats).encode() + b"\n")
        for _ in frames:
            pass


class Server(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True

    def get_request(self):
        sock, addr = super().get_request()
        return CTX.wrap_socket(sock, server_side=True), addr


def approve(argv):
    """Presses Link (or Deny) for a code, as its owner would on the website."""
    ap = argparse.ArgumentParser(prog="server_sim.py approve")
    ap.add_argument("--code", required=True)
    ap.add_argument("--account", required=True)
    ap.add_argument("--replace", action="store_true", help="keep the feeder the request names (Replace)")
    ap.add_argument("--deny", action="store_true")
    ap.add_argument("--server", default="feed.test:8443")
    a = ap.parse_args(argv)
    body = json.dumps({"user_code": a.code, "account": a.account, "replace": a.replace, "deny": a.deny}).encode()
    req = urllib.request.Request(f"https://{a.server}/test/approve", data=body, method="POST",
                                 headers={"Content-Type": "application/json", "X-Test": "approve"})
    ctx = ssl.create_default_context(cafile=TEST_CA)
    # The test CA has no keyUsage, which Python 3.13's strict checks refuse (oceania-feeder accepts it).
    ctx.verify_flags &= ~ssl.VERIFY_X509_STRICT
    try:
        with urllib.request.urlopen(req, context=ctx, timeout=10) as r:
            print(r.read().decode())
    except urllib.error.HTTPError as e:
        print(f"approve: HTTP {e.code} {e.read().decode()}", file=sys.stderr)
        sys.exit(1)


def main():
    global ARGS, CTX
    if sys.argv[1:2] == ["approve"]:
        approve(sys.argv[2:])
        return
    ap = argparse.ArgumentParser()
    ap.add_argument("--cert", required=True)
    ap.add_argument("--key", required=True)
    ap.add_argument("--listen", default="127.0.0.1:8443")
    ap.add_argument("--link-host", default="my.feed.test",
                    help="the host of verification links: oceania-feeder shows only links on the server's parent domain")
    ap.add_argument("--state", required=True)
    ARGS = ap.parse_args()
    os.makedirs(ARGS.state, exist_ok=True)
    CTX = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    CTX.load_cert_chain(ARGS.cert, ARGS.key)
    CTX.set_alpn_protocols(["http/1.1"])
    host, port = ARGS.listen.rsplit(":", 1)
    socket.setdefaulttimeout(None)
    Server((host, int(port)), Handler).serve_forever()


if __name__ == "__main__":
    main()
