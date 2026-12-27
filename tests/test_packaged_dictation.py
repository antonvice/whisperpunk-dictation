"""Set SELFLAYER_TEST_APP to a signed .app to exercise the real streaming worker."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


@unittest.skipUnless(os.environ.get("SELFLAYER_TEST_APP"), "requires a packaged macOS app and local speech weights")
class PackagedDictation(unittest.TestCase):
    def test_streaming_english_commands_and_russian_sentence(self):
        binary = Path(os.environ["SELFLAYER_TEST_APP"]) / "Contents/MacOS/whisperpunk"
        with tempfile.TemporaryDirectory() as directory:
            for voice, phrase in [
                ("Samantha", "Open Safari."),
                ("Samantha", "Commit."),
                ("Samantha", "Kubernetes."),
                ("Samantha", "Git rebase."),
                ("Milena", "Пожалуйста, положи синюю папку на кухонный стол."),
            ]:
                with self.subTest(phrase=phrase):
                    audio = Path(directory) / "sample.wav"
                    subprocess.run(["say", "-v", voice, "-o", audio, "--file-format=WAVE",
                                    "--data-format=LEI16@16000", phrase], check=True, timeout=20)
                    output = subprocess.run([binary, "--transcribe-file", audio, "--stream", "--language", "en_ru"],
                                            capture_output=True, text=True, timeout=90)
                    self.assertEqual(output.returncode, 0, output.stderr[-600:])
                    text = json.loads(output.stdout)["text"]
                    self.assertEqual(text.casefold().strip(" .!?"), phrase.casefold().strip(" .!?"))
