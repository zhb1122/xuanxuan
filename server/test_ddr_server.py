"""Tests for the self-hosted server: python -m pytest -q test_ddr_server.py"""

import base64
import ipaddress
import struct
import tempfile
import unittest
import unittest.mock
import uuid
from pathlib import Path

from aiohttp.test_utils import TestClient, TestServer

import ddr_server
from ddr_server import State, create_app, stun_reply

KEY = "test-enrollment-key-123"


class ServerTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.state = State(Path(self.tmp.name), KEY, "rv.example.com", 3478)
        self.client = TestClient(TestServer(create_app(self.state)))
        await self.client.start_server()

    async def asyncTearDown(self):
        await self.client.close()
        self.tmp.cleanup()

    def auth(self, token):
        return {"Authorization": f"Bearer {token}"}

    def no_minute_limits(self):
        # These tests are about the three-hour budget, not the per-minute limits.
        for name in ("IP_ATTEMPTS", "DEVICE_ATTEMPTS"):
            patcher = unittest.mock.patch.object(ddr_server, name, 1000)
            patcher.start()
            self.addCleanup(patcher.stop)

    async def register(self, code="123456"):
        resp = await self.client.post("/v1/devices", headers=self.auth(KEY), json={
            "installation_id": str(uuid.uuid4()), "name": "pc", "access_password": code,
            "certificate": base64.b64encode(b"cert").decode(),
        })
        self.assertEqual(resp.status, 201)
        return await resp.json()

    async def test_registration_needs_the_enrollment_key(self):
        resp = await self.client.post("/v1/devices", headers=self.auth("wrong-key-xxxxxxxx"), json={})
        self.assertEqual(resp.status, 401)
        device = await self.register()
        self.assertRegex(device["device_code"], r"^[1-9]\d{8}$")

    async def test_session_udp_exchange_and_tokens(self):
        device = await self.register("123 456")
        code = device["device_code"]
        bad = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "654321"})
        self.assertEqual(bad.status, 401)
        ok = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123-456"})
        self.assertEqual(ok.status, 201)
        session = await ok.json()
        self.assertTrue(session["udp_control"])
        self.assertTrue(session["relay"])
        pend = await (await self.client.get("/v1/sessions/pending", headers=self.auth(device["device_token"]))).json()
        self.assertEqual(len(pend), 1)
        host_token, sid = pend[0]["host_token"], session["session_id"]
        # Picked up once.
        again = await (await self.client.get("/v1/sessions/pending", headers=self.auth(device["device_token"]))).json()
        self.assertEqual(again, [])

        offer = {"candidates": ["192.168.1.5:5000", "[2001:db8::1]:6000"], "token": "ab" * 16}
        self.assertEqual((await self.client.post(f"/v1/sessions/{sid}/udp", headers=self.auth("nope"), json=offer)).status, 401)
        for payload in ({"candidates": ["0.0.0.0:1"], "token": offer["token"]},
                        {"candidates": ["10.0.0.1:1"], "token": "AB" * 16},
                        {"candidates": [], "token": offer["token"]}):
            r = await self.client.post(f"/v1/sessions/{sid}/udp", headers=self.auth(host_token), json=payload)
            self.assertEqual(r.status, 400, payload)
        await self.client.post(f"/v1/sessions/{sid}/udp", headers=self.auth(host_token), json=offer)
        own = await (await self.client.get(f"/v1/sessions/{sid}/udp", headers=self.auth(host_token))).json()
        self.assertFalse(own["ready"])
        seen = await (await self.client.get(f"/v1/sessions/{sid}/udp", headers=self.auth(session["viewer_token"]))).json()
        self.assertEqual(seen, {"ready": True, **offer})

    async def test_wrong_codes_lock_the_device(self):
        self.no_minute_limits()
        device = await self.register()
        code = device["device_code"]
        limit = ddr_server.DEVICE_DAILY_FAILURES
        for i in range(limit):
            r = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": f"{i:06d}"})
            self.assertEqual(r.status, 401)
        r = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
        self.assertEqual(r.status, 429)
        q = self.state.failures[code]
        q.extend(q.popleft() - ddr_server.DEVICE_FAILURE_WINDOW + 60 for _ in range(len(q)))
        self.assertFalse(self.state.device_failures_allowed(code))
        q.extend(q.popleft() - 61 for _ in range(len(q)))
        self.assertTrue(self.state.device_failures_allowed(code))

    async def test_offline_or_not_accepting_device_is_refused(self):
        self.no_minute_limits()
        device = await self.register()
        code = device["device_code"]
        await self.client.post("/v1/heartbeat", headers=self.auth(device["device_token"]), json={"accept_code": False})
        r = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
        self.assertEqual(r.status, 401)
        for _ in range(25):  # wrong codes while not taking codes are not counted
            r = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "999999"})
            self.assertEqual(r.status, 401)
        self.state.accept_code[code] = True
        seen = self.state.online.pop(code)
        r = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
        self.assertEqual(r.status, 401)
        self.assertTrue(self.state.device_failures_allowed(code))
        self.state.online[code] = seen
        r = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
        self.assertEqual(r.status, 201)

    async def test_stun_list_names_the_public_host(self):
        got = await (await self.client.get("/v1/stun")).json()
        self.assertEqual(got["servers"][0], "rv.example.com:3478")

    async def test_successful_logins_do_not_trip_rate_limits(self):
        device = await self.register()
        code = device["device_code"]
        tok = device["device_token"]
        for _ in range(ddr_server.DEVICE_ATTEMPTS + 20):
            ok = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
            self.assertEqual(ok.status, 201)
            sid = (await ok.json())["session_id"]
            # Host immediately drops / viewer abandons -> simulated by releasing the slot via expire.
            self.state.sessions[sid].last_active -= ddr_server.SESSION_TTL + 1
            self.state.expire()
            self.assertNotIn(sid, self.state.sessions)
        self.assertEqual(self.state.store.get(code)["device_code"], code)
        self.assertFalse(self.state.attempts.get(f"devfail:{code}"))

    async def test_relay_active_sessions_expire_and_release_capacity(self):
        import time
        with unittest.mock.patch.object(ddr_server, "RELAY_IDLE_TIMEOUT", 10000):
            device = await self.register()
            code = device["device_code"]
            sids = []
            for _ in range(ddr_server.MAX_DEVICE_SESSIONS):
                ok = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
                self.assertEqual(ok.status, 201)
                sids.append((await ok.json())["session_id"])
            full = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
            self.assertEqual(full.status, 429)
            # Simulate active relay on all of them: they must NOT expire under normal SESSION_TTL.
            for sid in sids:
                self.state.sessions[sid].relay_conns["viewer"] = (None, None)
                self.state.sessions[sid].last_active = time.monotonic() - ddr_server.SESSION_TTL - 5
            self.state.expire()
            self.assertEqual(len(self.state.sessions), len(sids))
            # Once the relays close (conns removed), idle sessions past SESSION_TTL expire and free slots.
            for sid in sids:
                self.state.sessions[sid].relay_conns.clear()
            self.state.expire()
            self.assertNotIn(sids[0], self.state.sessions)
            ok = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
            self.assertEqual(ok.status, 201)

    async def test_relay_pipe_transfers_both_ways_and_frees_session(self):
        import asyncio
        from ddr_server import handle_relay
        device = await self.register()
        code = device["device_code"]
        r = await self.client.post("/v1/sessions", json={"device_code": code, "access_password": "123456"})
        info = await r.json()
        sid = info["session_id"]
        session = self.state.sessions[sid]

        server = await asyncio.start_server(lambda rd, wr: handle_relay(rd, wr, self.state), "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]

        async def conn(tok):
            rd, wr = await asyncio.open_connection("127.0.0.1", port)
            wr.write(f"{sid}\n{tok}\n".encode())
            await wr.drain()
            return rd, wr

        hr, hw = await conn(session.host_token)
        vr, vw = await conn(session.viewer_token)
        vw.write(b"ping-from-viewer")
        await vw.drain()
        self.assertEqual(await asyncio.wait_for(hr.read(16), 3), b"ping-from-viewer")
        hw.write(b"frame-from-host")
        await hw.drain()
        self.assertEqual(await asyncio.wait_for(vr.read(15), 3), b"frame-from-host")

        vw.close()
        hw.close()
        server.close()
        await asyncio.sleep(0.2)
        self.assertNotIn(sid, self.state.sessions)
        import sqlite3
        with tempfile.TemporaryDirectory() as td:
            local_state = State(Path(td), KEY, "rv.example.com", 3478)
            local_client = TestClient(TestServer(create_app(local_state)))
            await local_client.start_server()
            self.assertEqual((await local_client.get("/healthz")).status, 200)
            await local_client.close()
            with self.assertRaises(sqlite3.ProgrammingError):
                local_state.store.db.execute("SELECT 1")


class StunTests(unittest.TestCase):
    def decode(self, reply, txid):
        msg_type, length, magic = struct.unpack("!HHI", reply[:8])
        self.assertEqual((msg_type, magic), (0x0101, 0x2112A442))
        self.assertEqual(reply[8:20], txid)
        attr_type, attr_len = struct.unpack("!HH", reply[20:24])
        self.assertEqual(attr_type, 0x0020)
        family, xport = reply[25], struct.unpack("!H", reply[26:28])[0]
        port = xport ^ 0x2112
        if family == 1:
            ip = ipaddress.IPv4Address(struct.unpack("!I", reply[28:32])[0] ^ 0x2112A442)
        else:
            key = struct.pack("!I", 0x2112A442) + txid
            ip = ipaddress.IPv6Address(bytes(a ^ b for a, b in zip(reply[28:44], key)))
        return str(ip), port

    def test_binding_reply_carries_the_sender_address(self):
        txid = bytes(range(12))
        req = struct.pack("!HHI", 0x0001, 0, 0x2112A442) + txid
        self.assertEqual(self.decode(stun_reply(req, "203.0.113.7", 40000), txid), ("203.0.113.7", 40000))
        self.assertEqual(self.decode(stun_reply(req, "2001:db8::9", 5), txid), ("2001:db8::9", 5))
        self.assertEqual(self.decode(stun_reply(req, "::ffff:198.51.100.2", 7), txid), ("198.51.100.2", 7))
        self.assertIsNone(stun_reply(b"junk", "1.2.3.4", 1))
        self.assertIsNone(stun_reply(struct.pack("!HHI", 0x0101, 0, 0x2112A442) + txid, "1.2.3.4", 1))


if __name__ == "__main__":
    unittest.main()
