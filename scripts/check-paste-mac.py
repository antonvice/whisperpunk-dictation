#!/usr/bin/env python3
"""Read back actual dictation pastes in a disposable native and keyboard-only editor."""
import argparse
import json
import plistlib
import subprocess
import tempfile
import uuid
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", nargs="?", type=Path, default=Path("/Applications/Selflayer.app"))
    app = parser.parse_args().app.resolve()
    if not (app / "Contents/MacOS/whisperpunk").is_file():
        parser.error("Choose a built Selflayer app bundle")
    with tempfile.TemporaryDirectory(prefix="whisperpunk-paste-") as directory:
        scratch = Path(directory)
        receiver = scratch / "Paste Receiver.app"
        bin_dir = receiver / "Contents/MacOS"
        bin_dir.mkdir(parents=True)
        (receiver / "Contents/Info.plist").write_bytes(plistlib.dumps({
            "CFBundleName": "Selflayer Paste Check",
            "CFBundleExecutable": "Receiver",
            "CFBundleIdentifier": f"local.whisperpunk.pastecheck.x{uuid.uuid4().hex}",
            "CFBundleVersion": "1",
            "CFBundlePackageType": "APPL",
            "NSPrincipalClass": "WhisperpunkPasteReceiver",
        }))
        source = Path(__file__).with_name("fixtures") / "PasteReceiver.swift"
        subprocess.run(["xcrun", "swiftc", str(source), "-o", str(bin_dir / "Receiver")], check=True)
        report = scratch / "result.json"
        subprocess.run(["open", "-n", "-W", str(receiver), "--args", str(app), str(report)], check=True, timeout=35)
        result = json.loads(report.read_text())
        print(json.dumps(result, indent=2))
        if not result["passed"]:
            raise SystemExit(1)


if __name__ == "__main__":
    main()
