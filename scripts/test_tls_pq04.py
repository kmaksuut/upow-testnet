#!/usr/bin/env python3
"""Local PQ04 TLS configuration minimum & downgrade-rejection checks."""

import importlib.util
import pathlib
import re
import ssl
import sys
import unittest

REPO = pathlib.Path(__file__).resolve().parent.parent


def load_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


class TestTlsPq04(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.gw = load_module("upow_gw_tls_pq04", REPO / "scripts" / "upow-gateway.py")
        cls.caddy = (REPO / "scripts" / "Caddyfile.testnet").read_text(encoding="utf-8")
        cls.nginx = (REPO / "scripts" / "public-edge.conf.example").read_text(encoding="utf-8")
        cls.solo = (REPO / "crates" / "upow-solo" / "src" / "remote.rs").read_text(encoding="utf-8")

    def test_gateway_ssl_context_enforces_tls12_min_and_prefers_tls13(self):
        ctx = self.gw.build_tls_server_context()
        self.assertGreaterEqual(ctx.minimum_version, ssl.TLSVersion.TLSv1_2)
        if hasattr(ssl.TLSVersion, "TLSv1_3"):
            self.assertEqual(ctx.maximum_version, ssl.TLSVersion.TLSv1_3)
        self.assertTrue(ctx.options & ssl.OP_NO_COMPRESSION)
        self.assertTrue(ctx.options & ssl.OP_CIPHER_SERVER_PREFERENCE)

    def test_caddy_tls_hardening(self):
        self.assertRegex(self.caddy, r"protocols\s+tls1\.2\s+tls1\.3")
        self.assertIn("Strict-Transport-Security", self.caddy)
        self.assertIn("X-Content-Type-Options nosniff", self.caddy)
        self.assertNotIn("tls1.0", self.caddy.lower())
        self.assertNotIn("tls1.1", self.caddy.lower())
        self.assertNotIn("http://", self.caddy)

    def test_nginx_tls_hardening(self):
        self.assertRegex(self.nginx, r"ssl_protocols\s+TLSv1\.3\s+TLSv1\.2;")
        self.assertIn("ssl_prefer_server_ciphers on;", self.nginx)
        self.assertIn("ssl_session_tickets off;", self.nginx)
        self.assertIn("Strict-Transport-Security", self.nginx)
        self.assertIn("X25519MLKEM768", self.nginx)
        self.assertNotIn("TLSv1.0", self.nginx)
        self.assertNotIn("TLSv1.1", self.nginx)
        self.assertNotRegex(self.nginx, r"ssl_protocols[^;]*\bTLSv1\b(?!\.)")

    def test_solo_client_forbids_insecure_and_old_tls(self):
        solo_prod = self.solo.split("#[cfg(test)]", 1)[0]
        self.assertIn('"--proto"', solo_prod)
        self.assertIn('"=https"', solo_prod)
        self.assertIn('"--tlsv1.2"', solo_prod)
        for bad in ("--insecure", "--tlsv1.0", "--tlsv1.1", "http://"):
            self.assertNotIn(bad, solo_prod)

    def test_managed_proxy_scripts_have_no_insecure_tls_downgrades(self):
        files = [
            REPO / "scripts" / "upow-gateway.py",
            REPO / "scripts" / "gateway_router.py",
            REPO / "scripts" / "Caddyfile.testnet",
            REPO / "scripts" / "public-edge.conf.example",
        ]
        forbidden = [
            r"--insecure",
            r"\bCERT_NONE\b",
            r"check_hostname\s*=\s*False",
            r"TLSv1_0",
            r"TLSv1_1",
            r"PROTOCOL_TLSv1(?!_)",
            r"PROTOCOL_SSLv",
        ]
        for path in files:
            text = path.read_text(encoding="utf-8")
            for pat in forbidden:
                self.assertIsNone(
                    re.search(pat, text),
                    f"Forbidden insecure TLS pattern {pat!r} found in {path}",
                )


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestTlsPq04)
    res = unittest.TextTestRunner(verbosity=2).run(suite)
    if not res.wasSuccessful():
        sys.exit(1)
    print("TEST_TLS_PQ04_OK")
