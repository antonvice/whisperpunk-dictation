import json
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from urllib.request import build_opener, ProxyHandler

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import speech_server


class SpeechServer(unittest.TestCase):
    def test_loopback_only(self):
        self.assertEqual(speech_server.local_base("http://localhost:8632/v1/"), "http://127.0.0.1:8632/v1")
        for value in ("https://example.org/v1", "http://localhost@example.org", "http://user@localhost", "http://127.0.0.1/?key=test"):
            with self.assertRaises(ValueError):
                speech_server.local_base(value)

    def test_multipart_audio_with_explicit_and_auto_language(self):
        received = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                received.append((self.path, self.headers, self.rfile.read(int(self.headers["Content-Length"]))))
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'{"text":"Hello"}')

            def log_message(self, *args):
                pass

        with HTTPServer(("127.0.0.1", 0), Handler) as server, tempfile.TemporaryDirectory() as root:
            path = Path(root) / "speech-server.json"
            path.write_text(json.dumps({"endpoint": f"http://127.0.0.1:{server.server_port}/v1", "model":"sample"}))
            config = speech_server.load(path)
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                for language in (None, "ru"):
                    result = speech_server.decode(build_opener(ProxyHandler({})), config, b"RIFF-test", language)
                    self.assertEqual(result["text"], "Hello")
            finally:
                server.shutdown()
                worker.join()
        for route, headers, body in received:
            self.assertEqual(route, "/v1/audio/transcriptions")
            self.assertNotIn("Authorization", headers)
            self.assertIn(b'filename="speech.wav"', body)
            self.assertIn(b'RIFF-test', body)
            self.assertIn(b'name="model"\r\n\r\nsample', body)
        self.assertNotIn(b'name="language"', received[0][2])
        self.assertIn(b'name="language"\r\n\r\nru', received[1][2])
