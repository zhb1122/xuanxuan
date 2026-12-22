#!/usr/bin/env python3
"""DDRemote self-hosted rendezvous server.

What it does, and nothing else:
  * registers devices (a nine-digit device ID and a hashed access code);
  * checks the access code when someone asks to connect;
  * swaps the two sides' UDP hole-punching candidates (udp-control-v1);
  * answers STUN binding requests, so each side learns its public address.

It never carries the remote desktop itself: once both sides have punched through their NATs,
they talk to each other directly over QUIC, end-to-end encrypted with the host's certificate.
There is no relay: two networks that cannot be punched (for example both behind symmetric
NAT) cannot connect through this server.

Configuration (environment):
  DDR_PORT             HTTPS port (default 21118)
  DDR_STUN_PORT        UDP STUN port (default 3478)
  DDR_PUBLIC_HOST      host name or IP clients use for STUN (default: the HTTPS Host header)
  DDR_STATE_DIR        where devices.db lives (default ./state)
  DDR_ENROLLMENT_KEY   shared key a device needs to register (at least 16 characters)
  DDR_TLS_CERT, DDR_TLS_KEY   certificate and key for HTTPS (required unless DDR_BIND is loopback)
  DDR_BIND             listen address (default 0.0.0.0)
"""

from __future__ import annotations

import asyncio
import hashlib
import hmac
import ipaddress
import json
import os
import re
import secrets
import socket
import sqlite3
import ssl
import struct
import time
import uuid
from collections import deque
from dataclasses import dataclass, field
from pathlib import Path

from aiohttp import web

VERSION = "1.1.0"
PASSWORD_N = 16384  # scrypt cost, as the official service
ONLINE_TTL = float(os.environ.get("DDR_ONLINE_TTL", "45"))  # seconds without a heartbeat before a device counts as offline
WAITING_TTL = float(os.environ.get("DDR_WAITING_TTL", "45"))  # an invitation the host has not picked up
SESSION_TTL = float(os.environ.get("DDR_SESSION_TTL", "150"))  # idle lifetime of a claimed session swapping candidates
RELAY_IDLE_TIMEOUT = float(os.environ.get("DDR_RELAY_IDLE_TIMEOUT", "180"))  # kill dead relay pipes after this silence
RELAY_CHUNK = 256 * 1024
MAX_SESSIONS = int(os.environ.get("DDR_MAX_SESSIONS", "1024"))
MAX_DEVICE_SESSIONS = int(os.environ.get("DDR_MAX_DEVICE_SESSIONS", "16"))
MAX_BODY = 64 * 1024
RATE_WINDOW = 60.0
IP_REQUEST_LIMIT = int(os.environ.get("DDR_IP_REQUEST_LIMIT", "300"))  # total create_session calls per IP per minute
IP_ATTEMPTS = int(os.environ.get("DDR_IP_FAIL_LIMIT", "60"))  # WRONG-code attempts per address per minute
DEVICE_ATTEMPTS = int(os.environ.get("DDR_DEVICE_FAIL_LIMIT", "30"))  # WRONG-code attempts at one device per minute
DEVICE_DAILY_FAILURES = int(os.environ.get("DDR_DEVICE_FAILURES", "30"))  # wrong access codes one device accepts per DEVICE_FAILURE_WINDOW
DEVICE_FAILURE_WINDOW = float(os.environ.get("DDR_DEVICE_FAILURE_WINDOW", str(3 * 3600)))
REGISTRATIONS_PER_IP = int(os.environ.get("DDR_REG_LIMIT", "60"))  # per minute
UDP_TOKEN_HEX = re.compile(r"[0-9a-f]{32}\Z")
STATE = web.AppKey("state", object)


def normalize_access_code(raw: str) -> str:
    trimmed = raw.strip()
    if trimmed and all(ch.isascii() and (ch.isdigit() or ch in " -") for ch in trimmed):
        return "".join(ch for ch in trimmed if ch.isdigit())
    return trimmed


def token_hash(value: str) -> str:
    return hashlib.sha256(value.encode()).hexdigest()


def password_hash(password: str, salt: bytes) -> bytes:
    return hashlib.scrypt(password.encode(), salt=salt, n=PASSWORD_N, r=8, p=1, dklen=32)


def parse_socket_address(raw: object) -> str:
    """ip:port or [ipv6]:port, no wildcard, link-local or multicast address."""
    if not isinstance(raw, str) or not 3 <= len(raw) <= 64 or not raw.isascii() or any(c.isspace() for c in raw):
        raise ValueError("invalid socket address")
    if raw.startswith("["):
        if "]:" not in raw:
            raise ValueError("invalid IPv6 socket address")
        host_part, port_part = raw[1:].split("]:", 1)
        if "%" in host_part:
            raise ValueError("IPv6 scope zone is not allowed")
        ip = ipaddress.IPv6Address(host_part)
    else:
        host_part, sep, port_part = raw.rpartition(":")
        if sep != ":" or ":" in host_part:
            raise ValueError("invalid IPv4 socket address")
        ip = ipaddress.IPv4Address(host_part)
    if ip.is_unspecified or ip.is_multicast or ip.is_link_local:
        raise ValueError("address not allowed")
    if not port_part.isdigit() or not 1 <= int(port_part) <= 65535:
        raise ValueError("invalid port")
    return f"[{ip}]:{int(port_part)}" if ip.version == 6 else f"{ip}:{int(port_part)}"


def rate_key(ip: str) -> str:
    """IPv6 counts per /64: one host usually owns the whole prefix."""
    try:
        addr = ipaddress.ip_address(ip)
    except ValueError:
        return ip
    if addr.version == 6:
        if addr.ipv4_mapped is not None:
            return str(addr.ipv4_mapped)
        return str(ipaddress.IPv6Network((addr, 64), strict=False))
    return str(addr)


class Store:
    def __init__(self, path: Path):
        path.parent.mkdir(parents=True, exist_ok=True)
        self.db = sqlite3.connect(path, isolation_level=None)
        self.db.row_factory = sqlite3.Row
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute(
            """CREATE TABLE IF NOT EXISTS devices (
                   device_code TEXT PRIMARY KEY,
                   installation_id TEXT UNIQUE NOT NULL,
                   name TEXT NOT NULL,
                   token_hash TEXT UNIQUE NOT NULL,
                   password_salt BLOB NOT NULL,
                   password_hash BLOB NOT NULL,
                   certificate TEXT NOT NULL,
                   reclaim_hash TEXT,
                   created_at REAL NOT NULL
               )"""
        )

    def get(self, code: str):
        return self.db.execute("SELECT * FROM devices WHERE device_code=?", (code,)).fetchone()

    def authenticate(self, token: str):
        return self.db.execute("SELECT * FROM devices WHERE token_hash=?", (token_hash(token),)).fetchone()

    def register(self, installation: str, name: str, token: str, salt: bytes, digest: bytes,
                 certificate: str, reclaim_token: str | None) -> str:
        rec_hash = token_hash(reclaim_token) if reclaim_token else None
        existing = self.db.execute(
            "SELECT device_code, reclaim_hash FROM devices WHERE installation_id=?", (installation,)
        ).fetchone()
        if existing is not None:
            # The same installation coming back (reinstalled, lost its token) keeps its ID.
            if rec_hash and existing["reclaim_hash"] and hmac.compare_digest(rec_hash, existing["reclaim_hash"]):
                self.db.execute(
                    "UPDATE devices SET name=?, token_hash=?, password_salt=?, password_hash=?, certificate=? WHERE device_code=?",
                    (name, token_hash(token), salt, digest, certificate, existing["device_code"]),
                )
                return existing["device_code"]
            raise ValueError("installation already registered")
        for _ in range(100):
            code = str(100_000_000 + secrets.randbelow(900_000_000))
            try:
                self.db.execute(
                    """INSERT INTO devices (device_code, installation_id, name, token_hash, password_salt,
                           password_hash, certificate, reclaim_hash, created_at) VALUES (?,?,?,?,?,?,?,?,?)""",
                    (code, installation, name, token_hash(token), salt, digest, certificate, rec_hash, time.time()),
                )
                return code
            except sqlite3.IntegrityError:
                if self.db.execute("SELECT 1 FROM devices WHERE installation_id=?", (installation,)).fetchone():
                    raise ValueError("installation already registered") from None
        raise RuntimeError("device ID allocation exhausted")

    def update_password(self, code: str, salt: bytes, digest: bytes) -> bool:
        cur = self.db.execute("UPDATE devices SET password_salt=?, password_hash=? WHERE device_code=?", (salt, digest, code))
        return cur.rowcount == 1

    def remove(self, code: str) -> None:
        self.db.execute("DELETE FROM devices WHERE device_code=?", (code,))


@dataclass
class Session:
    session_id: str
    device_code: str
    host_token: str
    viewer_token: str
    created_at: float = field(default_factory=time.monotonic)
    claimed: bool = False
    udp_host: dict | None = None
    udp_viewer: dict | None = None
    last_active: float = field(default_factory=time.monotonic)
    relay_conns: dict = field(default_factory=dict)
    relay_event: object | None = None
    bytes_relayed: int = 0

    @property
    def relay_active(self) -> bool:
        return bool(self.relay_conns)


class State:
    def __init__(self, state_dir: Path, enrollment_key: str, public_host: str, stun_port: int, relay_port: int = 0):
        self.store = Store(state_dir / "devices.db")
        self.enrollment_key = enrollment_key
        self.public_host = public_host
        self.stun_port = stun_port
        self.relay_port = relay_port
        self.sessions: dict[str, Session] = {}
        self.online: dict[str, float] = {}
        self.accept_code: dict[str, bool] = {}
        self.attempts: dict[str, deque] = {}
        self.failures: dict[str, deque] = {}
        self.password_slots = asyncio.Semaphore(int(os.environ.get("DDR_SCRYPT_SLOTS", "2")))
        self.auth_fail_count = 0
        self.dummy_salt = secrets.token_bytes(16)
        self.dummy_digest = password_hash("not-a-real-code", self.dummy_salt)
        self.last_prune = 0.0

    def is_online(self, code: str) -> bool:
        seen = self.online.get(code)
        return seen is not None and time.monotonic() - seen < ONLINE_TTL

    def allowed(self, keys: list[tuple[str, int]], commit: bool = True) -> bool:
        """With commit=True counts one attempt under every key, unless one is already at its limit.
        With commit=False only inspects current usage without recording a hit."""
        now = time.monotonic()
        if now - self.last_prune >= 1:
            self.last_prune = now
            for key in [k for k, q in self.attempts.items() if not q or now - q[-1] >= RATE_WINDOW]:
                del self.attempts[key]
        queues = []
        for key, limit in keys:
            q = self.attempts.get(key)
            if q is not None:
                while q and now - q[0] >= RATE_WINDOW:
                    q.popleft()
            if q is not None and len(q) >= limit:
                return False
            queues.append(q if q is not None else self.attempts.setdefault(key, deque()))
        if commit:
            for q in queues:
                q.append(now)
        return True

    def device_failures_allowed(self, code: str) -> bool:
        q = self.failures.get(code)
        if not q:
            return True
        now = time.time()
        while q and now - q[0] >= DEVICE_FAILURE_WINDOW:
            q.popleft()
        return len(q) < DEVICE_DAILY_FAILURES

    def record_failure(self, code: str) -> None:
        self.failures.setdefault(code, deque()).append(time.time())

    async def derive(self, password: str, salt: bytes) -> bytes:
        async with self.password_slots:
            return await asyncio.to_thread(password_hash, password, salt)

    def drop_session(self, sid: str) -> None:
        session = self.sessions.pop(sid, None)
        if session is None:
            return
        for _r, w in list(session.relay_conns.values()):
            try:
                w.close()
            except Exception:
                pass
        session.relay_conns.clear()
        session.relay_event = None

    def expire(self) -> None:
        now = time.monotonic()
        for sid, s in list(self.sessions.items()):
            if s.relay_conns:
                ttl = RELAY_IDLE_TIMEOUT
            elif s.claimed:
                ttl = SESSION_TTL
            else:
                ttl = WAITING_TTL
            if now - s.last_active >= ttl:
                self.drop_session(sid)


def error(status: int, message: str, code: str | None = None, retry_after: int | None = None) -> web.Response:
    payload = {"error": message}
    if code is not None:
        payload["code"] = code
    headers = {}
    if retry_after is not None:
        headers["Retry-After"] = str(retry_after)
    return web.json_response(payload, status=status, headers=headers)


def bearer(request: web.Request) -> str:
    header = request.headers.get("Authorization", "")
    return header[7:].strip() if header.startswith("Bearer ") else ""


async def body(request: web.Request) -> dict:
    if request.content_length is not None and request.content_length > MAX_BODY:
        raise web.HTTPRequestEntityTooLarge(max_size=MAX_BODY, actual_size=request.content_length)
    raw = await request.content.read(MAX_BODY + 1)
    if len(raw) > MAX_BODY:
        raise web.HTTPRequestEntityTooLarge(max_size=MAX_BODY, actual_size=len(raw))
    try:
        data = json.loads(raw or b"{}")
    except ValueError:
        raise web.HTTPBadRequest(text='{"error": "invalid json"}', content_type="application/json")
    if not isinstance(data, dict):
        raise web.HTTPBadRequest(text='{"error": "invalid json"}', content_type="application/json")
    return data


def current_device(request: web.Request):
    token = bearer(request)
    return request.app[STATE].store.authenticate(token) if token else None


async def health(request: web.Request) -> web.Response:
    return web.json_response({"ok": True, "version": VERSION})


async def stun_servers(request: web.Request) -> web.Response:
    state = request.app[STATE]
    host = state.public_host or (request.host.rsplit(":", 1)[0] if request.host else "")
    host = host.strip("[]")
    if not host:
        return web.json_response({"servers": []})
    shown = f"[{host}]" if ":" in host else host
    servers = [f"{shown}:{state.stun_port}"]
    servers += [
        "stun.qq.com:3478",
        "stun.miwifi.com:3478",
        "stun.chat.bilibili.com:3478",
        "stun.cloudflare.com:3478",
    ]
    return web.json_response({"servers": servers})


async def register(request: web.Request) -> web.Response:
    state = request.app[STATE]
    if not hmac.compare_digest(bearer(request).encode(), state.enrollment_key.encode()):
        return error(401, "not authorized")
    if not state.allowed([(f"reg:{rate_key(request.remote or '')}", REGISTRATIONS_PER_IP)]):
        return error(429, "too many registrations")
    data = await body(request)
    installation, name = data.get("installation_id"), data.get("name")
    password, certificate = data.get("access_password"), data.get("certificate")
    reclaim = data.get("reclaim_token")
    if not all(isinstance(v, str) for v in (installation, name, password, certificate)):
        return error(400, "invalid registration")
    if reclaim is not None and (not isinstance(reclaim, str) or not 16 <= len(reclaim) <= 256):
        return error(400, "invalid registration")
    try:
        installation = str(uuid.UUID(installation))
    except ValueError:
        return error(400, "invalid registration")
    norm = normalize_access_code(password)
    if not 1 <= len(name.strip()) <= 128 or not 6 <= len(norm) <= 128 or not 0 < len(certificate) <= 12000:
        return error(400, "invalid registration")
    token, salt = secrets.token_urlsafe(32), secrets.token_bytes(16)
    digest = await state.derive(norm, salt)
    try:
        code = state.store.register(installation, name.strip(), token, salt, digest, certificate, reclaim)
    except ValueError:
        return error(409, "installation already registered")
    state.online[code] = time.monotonic()
    return web.json_response({"device_code": code, "device_token": token}, status=201)


async def heartbeat(request: web.Request) -> web.Response:
    state = request.app[STATE]
    device = current_device(request)
    if device is None:
        return error(401, "not authorized")
    data = await body(request)
    code = device["device_code"]
    if isinstance(data.get("accept_code"), bool):
        state.accept_code[code] = data["accept_code"]
    state.online[code] = time.monotonic()
    return web.json_response({"device_code": code, "online": True})


async def presence(request: web.Request) -> web.Response:
    state = request.app[STATE]
    device = current_device(request)
    if device is None:
        return error(401, "not authorized")
    data = await body(request)
    code = device["device_code"]
    accepting = bool(data.get("accepting", False))
    if isinstance(data.get("accept_code"), bool):
        state.accept_code[code] = data["accept_code"]
    if accepting:
        state.online[code] = time.monotonic()
    return web.json_response({"device_code": code, "present": True, "accepting": accepting})


async def update_password(request: web.Request) -> web.Response:
    state = request.app[STATE]
    device = current_device(request)
    if device is None:
        return error(401, "not authorized")
    code = device["device_code"]
    if not state.allowed([(f"pw:{code}", 20)]):
        return error(429, "too many attempts")
    data = await body(request)
    password = data.get("access_password")
    norm = normalize_access_code(password) if isinstance(password, str) else ""
    if not 6 <= len(norm) <= 128:
        return error(400, "invalid access password")
    salt = secrets.token_bytes(16)
    if not state.store.update_password(code, salt, await state.derive(norm, salt)):
        return error(401, "not authorized")
    return web.json_response({"ok": True, "device_code": code})


async def unregister(request: web.Request) -> web.Response:
    state = request.app[STATE]
    device = current_device(request)
    if device is None:
        return error(401, "not authorized")
    code = device["device_code"]
    state.store.remove(code)
    state.online.pop(code, None)
    for sid in [s.session_id for s in state.sessions.values() if s.device_code == code]:
        del state.sessions[sid]
    return web.json_response({"ok": True})


async def pending(request: web.Request) -> web.Response:
    state = request.app[STATE]
    device = current_device(request)
    if device is None:
        return error(401, "not authorized")
    state.expire()
    state.online[device["device_code"]] = time.monotonic()
    tickets = []
    for session in state.sessions.values():
        if session.device_code == device["device_code"] and not session.claimed:
            session.claimed = True
            session.last_active = time.monotonic()
            tickets.append({"session_id": session.session_id, "host_token": session.host_token,
                            "udp_control": True, "relay": True, "relay_port": state.relay_port})
    return web.json_response(tickets)


async def create_session(request: web.Request) -> web.Response:
    state = request.app[STATE]
    data = await body(request)
    code, password = data.get("device_code"), data.get("access_password")
    ip_key = rate_key(request.remote or "")
    state.expire()

    # 1) Generous total request ceiling per IP (protects scrypt CPU even from heavy retry loops).
    if not state.allowed([(f"req:{ip_key}", IP_REQUEST_LIMIT)]):
        print(f"[ddr] 429 rate_limited (total) ip={ip_key}", flush=True)
        return error(429, "too many attempts", code="rate_limited", retry_after=30)

    fail_keys = [(f"ipfail:{ip_key}", IP_ATTEMPTS)]
    if isinstance(code, str) and len(code) == 9 and code.isascii() and code.isdigit():
        fail_keys.append((f"devfail:{code}", DEVICE_ATTEMPTS))

    # 2) Brute-force budgets only count WRONG codes — successful reconnects never get throttled.
    if not state.allowed(fail_keys, commit=False):
        print(f"[ddr] 429 too_many_attempts (fail window) code={code} ip={ip_key}", flush=True)
        return error(429, "too many attempts", code="too_many_attempts", retry_after=60)

    if not isinstance(code, str) or len(code) != 9 or not code.isascii() or not code.isdigit():
        state.allowed(fail_keys)
        state.auth_fail_count += 1
        return error(401, "connection denied")
    device = state.store.get(code)
    if device is not None and not state.device_failures_allowed(code):
        print(f"[ddr] 429 too_many_failures (3h budget) code={code} ip={ip_key}", flush=True)
        return error(429, "too many attempts", code="too_many_failures", retry_after=300)
    if not isinstance(password, str):
        state.allowed(fail_keys)
        state.auth_fail_count += 1
        return error(401, "connection denied")
    norm = normalize_access_code(password)
    if not 1 <= len(norm) <= 128:
        state.allowed(fail_keys)
        state.auth_fail_count += 1
        return error(401, "connection denied")
    # The same work whether or not the device exists.
    salt = device["password_salt"] if device else state.dummy_salt
    expected = device["password_hash"] if device else state.dummy_digest
    actual = await state.derive(norm, salt)
    available = device is not None and state.is_online(code) and state.accept_code.get(code, True)
    if not hmac.compare_digest(actual, expected):
        state.allowed(fail_keys)
        state.auth_fail_count += 1
        # Offline or not taking codes, the stored hash is a random lock value: even the right
        # code lands here, and counting it would lock the device after access is turned on.
        if available:
            state.record_failure(code)
        return error(401, "connection denied")
    if not available:
        reason = "device_missing" if device is None else ("offline" if not state.is_online(code) else "accept_disabled")
        state.auth_fail_count += 1
        print(f"[ddr] connect refused ({reason}) code={code} ip={ip_key}", flush=True)
        return error(401, "connection denied", code=reason)

    if len(state.sessions) >= MAX_SESSIONS or sum(s.device_code == code for s in state.sessions.values()) >= MAX_DEVICE_SESSIONS:
        print(f"[ddr] 429 session_capacity code={code} ip={ip_key} total_sessions={len(state.sessions)}", flush=True)
        return error(429, "session capacity reached", code="session_capacity", retry_after=15)
    session = Session(secrets.token_urlsafe(24), code, secrets.token_urlsafe(32), secrets.token_urlsafe(32))
    state.sessions[session.session_id] = session
    print(f"[ddr] create_session sid={session.session_id[:6]} device={code} viewer_ip={request.remote}", flush=True)
    return web.json_response({
        "session_id": session.session_id,
        "viewer_token": session.viewer_token,
        "certificate": device["certificate"],
        "udp_control": True,
        "relay": True,
        "relay_port": state.relay_port,
    }, status=201)


def session_role(state: State, request: web.Request) -> tuple[Session | None, str | None]:
    state.expire()
    session = state.sessions.get(request.match_info["session_id"])
    token = bearer(request)
    if session is None or not token:
        return None, None
    if hmac.compare_digest(token.encode(), session.host_token.encode()):
        return session, "host"
    if hmac.compare_digest(token.encode(), session.viewer_token.encode()):
        return session, "viewer"
    return None, None


async def post_udp(request: web.Request) -> web.Response:
    state = request.app[STATE]
    session, role = session_role(state, request)
    if session is None:
        return error(401, "not authorized")
    data = await body(request)
    candidates, token = data.get("candidates"), data.get("token")
    if (not isinstance(token, str) or not UDP_TOKEN_HEX.fullmatch(token)
            or not isinstance(candidates, list) or not 1 <= len(candidates) <= 16):
        return error(400, "invalid udp offer")
    try:
        clean = [parse_socket_address(item) for item in candidates]
    except ValueError:
        return error(400, "invalid udp offer")
    setattr(session, f"udp_{role}", {"candidates": clean, "token": token})
    session.last_active = time.monotonic()
    print(f"[ddr] udp_offer sid={session.session_id[:6]} role={role} ip={request.remote} candidates={clean}", flush=True)
    return web.json_response({"ok": True})


async def get_udp(request: web.Request) -> web.Response:
    state = request.app[STATE]
    session, role = session_role(state, request)
    if session is None:
        return error(401, "not authorized")
    session.last_active = time.monotonic()
    peer = session.udp_viewer if role == "host" else session.udp_host
    if peer is None:
        return web.json_response({"ready": False, "candidates": [], "token": None})
    return web.json_response({"ready": True, **peer})


class StunProtocol(asyncio.DatagramProtocol):
    """RFC 5389 Binding requests only: answers with the sender's address (XOR-MAPPED-ADDRESS)."""

    MAGIC = 0x2112A442

    def __init__(self) -> None:
        self.queries = 0

    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, data: bytes, addr) -> None:
        self.queries += 1
        reply = stun_reply(data, addr[0], addr[1])
        if reply is not None:
            self.transport.sendto(reply, addr)


def stun_reply(data: bytes, ip: str, port: int) -> bytes | None:
    if len(data) < 20:
        return None
    msg_type, _length, magic = struct.unpack("!HHI", data[:8])
    if msg_type != 0x0001 or magic != StunProtocol.MAGIC:
        return None
    txid = data[8:20]
    addr = ipaddress.ip_address(ip)
    if addr.version == 6 and addr.ipv4_mapped is not None:
        addr = addr.ipv4_mapped
    xport = port ^ (StunProtocol.MAGIC >> 16)
    if addr.version == 4:
        xaddr = struct.pack("!I", int(addr) ^ StunProtocol.MAGIC)
        value = struct.pack("!BBH", 0, 0x01, xport) + xaddr
    else:
        key = struct.pack("!I", StunProtocol.MAGIC) + txid
        xaddr = bytes(a ^ b for a, b in zip(addr.packed, key))
        value = struct.pack("!BBH", 0, 0x02, xport) + xaddr
    attr = struct.pack("!HH", 0x0020, len(value)) + value
    return struct.pack("!HHI", 0x0101, len(attr), StunProtocol.MAGIC) + txid + attr


WG_PUB_RE = re.compile(r"^[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]=$")


async def wg_register(request: web.Request) -> web.Response:
    """Register a WireGuard client public key and hand back its tunnel config details."""
    state = request.app[STATE]
    if not hmac.compare_digest(bearer(request).encode(), state.enrollment_key.encode()):
        return error(401, "not authorized")
    if not state.allowed([(f"wg:{rate_key(request.remote or '')}", 20)]):
        return error(429, "too many registrations")
    data = await body(request)
    pub = data.get("public_key")
    name = data.get("name") if isinstance(data.get("name"), str) else "pc"
    if not isinstance(pub, str) or not WG_PUB_RE.match(pub):
        return error(400, "invalid public key")
    name = re.sub(r"[^A-Za-z0-9._-]", "", name)[:32] or "pc"
    try:
        proc = await asyncio.create_subprocess_exec(
            "/usr/local/bin/wg-peer.py", "add", name, pub,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        out, _err = await asyncio.wait_for(proc.communicate(), 10.0)
    except Exception as exc:
        print(f"[ddr] wg_register exec error: {exc}", flush=True)
        return error(500, "wg peer registration failed")
    if proc.returncode != 0:
        print(f"[ddr] wg_register failed rc={proc.returncode} err={_err.decode(errors='replace')[:300]}", flush=True)
        return error(500, "wg peer registration failed")
    try:
        result = json.loads(out.decode())
    except ValueError:
        return error(500, "wg peer registration failed")
    return web.json_response(result, status=201)



async def handle_relay(reader, writer, state: "State") -> None:
    """Pair the host and viewer of one session on the TLS relay and pipe bytes both ways."""
    session = None
    registered = False
    peer_writer = None
    try:
        sid_line = await asyncio.wait_for(reader.readline(), 10.0)
        tok_line = await asyncio.wait_for(reader.readline(), 10.0)
        sid = sid_line.decode("utf-8", "replace").strip()
        tok = tok_line.decode("utf-8", "replace").strip()
        state.expire()
        session = state.sessions.get(sid)
        role = None
        if session is not None and tok:
            if hmac.compare_digest(tok.encode(), session.host_token.encode()):
                role = "host"
            elif hmac.compare_digest(tok.encode(), session.viewer_token.encode()):
                role = "viewer"
        if session is None or role is None or role in session.relay_conns:
            writer.close()
            return

        session.relay_conns[role] = (reader, writer)
        registered = True
        session.last_active = time.monotonic()
        try:
            writer.transport.set_write_buffer_limits(low=64 * 1024, high=4 * 1024 * 1024)
        except Exception:
            pass
        print(f"[ddr-relay] {role} connected sid={sid[:6]} peers={len(session.relay_conns)}", flush=True)
        try:
            if len(session.relay_conns) < 2:
                if session.relay_event is None:
                    session.relay_event = asyncio.Event()
                await asyncio.wait_for(session.relay_event.wait(), 30.0)
            peer_role = "viewer" if role == "host" else "host"
            peer = session.relay_conns.get(peer_role)
            mine = session.relay_conns.get(role)
            if peer is None or mine is None:
                return
            if session.relay_event is not None:
                session.relay_event.set()
            peer_writer = peer[1]
            try:
                peer_writer.transport.set_write_buffer_limits(low=64 * 1024, high=4 * 1024 * 1024)
            except Exception:
                pass
        except asyncio.TimeoutError:
            print(f"[ddr-relay] pairing timeout sid={sid[:6]} role={role}", flush=True)
            return

        pump_start = time.monotonic()
        count = 0
        try:
            while True:
                data = await asyncio.wait_for(reader.read(RELAY_CHUNK), timeout=RELAY_IDLE_TIMEOUT)
                if not data:
                    break
                count += len(data)
                session.last_active = time.monotonic()
                peer_writer.write(data)
                await peer_writer.drain()
        except Exception:
            pass
        finally:
            session.bytes_relayed += count
            print(f"[ddr-relay] {role} closed sid={session.session_id[:6]} dur={time.monotonic() - pump_start:.1f}s bytes={count}", flush=True)
    except Exception:
        pass
    finally:
        if session is not None and registered and role is not None:
            if session.relay_conns.get(role, (None, None))[0] is reader:
                session.relay_conns.pop(role, None)
        if peer_writer is not None:
            try:
                peer_writer.close()
            except Exception:
                pass
        try:
            writer.close()
        except Exception:
            pass
        # Release the session slot once the relay connection(s) have ended so slots never leak.
        if session is not None and not session.relay_conns and state.sessions.get(session.session_id) is session:
            state.drop_session(session.session_id)


def create_app(state: State) -> web.Application:
    app = web.Application(client_max_size=MAX_BODY)
    app[STATE] = state

    async def _close_store_on_cleanup(application: web.Application) -> None:
        application[STATE].store.db.close()

    app.on_cleanup.append(_close_store_on_cleanup)
    app.add_routes([
        web.get("/healthz", health),
        web.get("/v1/stun", stun_servers),
        web.post("/v1/wg/register", wg_register),
        web.post("/v1/devices", register),
        web.post("/v1/heartbeat", heartbeat),
        web.post("/v1/presence", presence),
        web.put("/v1/devices/me/password", update_password),
        web.delete("/v1/devices/me", unregister),
        web.get("/v1/sessions/pending", pending),
        web.post("/v1/sessions", create_session),
        web.post("/v1/sessions/{session_id}/udp", post_udp),
        web.get("/v1/sessions/{session_id}/udp", get_udp),
    ])
    return app


async def serve() -> None:
    port = int(os.environ.get("DDR_PORT", "21118"))
    stun_port = int(os.environ.get("DDR_STUN_PORT", "3478"))
    relay_port = int(os.environ.get("DDR_RELAY_PORT", "8090"))
    bind = os.environ.get("DDR_BIND", "0.0.0.0")
    key = os.environ.get("DDR_ENROLLMENT_KEY", "")
    if len(key) < 16:
        raise SystemExit("DDR_ENROLLMENT_KEY must be at least 16 characters")
    state = State(Path(os.environ.get("DDR_STATE_DIR", "state")), key,
                  os.environ.get("DDR_PUBLIC_HOST", "").strip(), stun_port, relay_port)
    tls = None
    cert, tls_key = os.environ.get("DDR_TLS_CERT"), os.environ.get("DDR_TLS_KEY")
    if cert and tls_key:
        tls = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
        tls.load_cert_chain(cert, tls_key)
    elif not ipaddress.ip_address(bind).is_loopback:
        raise SystemExit("DDR_TLS_CERT and DDR_TLS_KEY are required unless DDR_BIND is a loopback address")

    loop = asyncio.get_running_loop()
    stun_transports = []
    chosen_stun_port = None
    for family, host in ((socket.AF_INET, "0.0.0.0"), (socket.AF_INET6, "::")):
        try:
            sock = socket.socket(family, socket.SOCK_DGRAM)
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            if family == socket.AF_INET6:
                sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
            bind_port = stun_port if chosen_stun_port is None else chosen_stun_port
            sock.bind((host, bind_port))
            proto = StunProtocol()
            transport, _ = await loop.create_datagram_endpoint(lambda: proto, sock=sock)
            stun_transports.append(transport)
            bound_port = sock.getsockname()[1]
            if chosen_stun_port is None:
                chosen_stun_port = bound_port
                state.stun_port = bound_port
        except OSError as exc:
            print(f"STUN on {host}:{stun_port} unavailable: {exc}", flush=True)

    runner = web.AppRunner(create_app(state), access_log=None)
    await runner.setup()
    await web.TCPSite(runner, bind, port, ssl_context=tls).start()
    print(f"璇璇 server {VERSION} on {'https' if tls else 'http'}://{bind}:{port}, STUN udp/{state.stun_port}", flush=True)
    if tls is not None and relay_port > 0:
        async def _relay_client(reader, writer):
            await handle_relay(reader, writer, state)
        await asyncio.start_server(_relay_client, bind, relay_port, ssl=tls)
        print(f"relay on tls://{bind}:{relay_port}", flush=True)
    try:
        tick = 0
        while True:
            await asyncio.sleep(30)
            state.expire()
            tick += 1
            if tick >= 10:
                tick = 0
                active_relays = sum(1 for s in state.sessions.values() if s.relay_active)
                if state.sessions or state.auth_fail_count:
                    print(f"[ddr] stats sessions={len(state.sessions)} active_relays={active_relays} auth_fails_5m={state.auth_fail_count}", flush=True)
                    state.auth_fail_count = 0
    finally:
        for t in stun_transports:
            t.close()


if __name__ == "__main__":
    try:
        import uvloop  # type: ignore
        uvloop.install()
    except ImportError:
        pass
    asyncio.run(serve())
