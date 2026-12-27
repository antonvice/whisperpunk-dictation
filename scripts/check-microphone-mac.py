#!/usr/bin/env python3
"""Opt-in signed-app microphone check; --stall verifies recovery from a frozen recorder.

Records briefly into memory only. No models, paste, actions, or permission changes.
"""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time


def processes():
    rows = {}
    for line in subprocess.check_output(['ps', '-axo', 'pid=,ppid=,args='], text=True).splitlines():
        fields = line.strip().split(None, 2)
        if len(fields) == 3:
            rows[int(fields[0])] = (int(fields[1]), fields[2])
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', nargs='?', default='/Applications/Selflayer.app')
    parser.add_argument('--cycles', type=int, default=10, choices=range(1, 21), metavar='1..20')
    parser.add_argument('--cancel-between', action='store_true', help='Cancel an actual native startup before every capture.')
    parser.add_argument('--stall', action='store_true', help='Freeze only this check’s first recorder startup; require automatic replacement.')
    parser.add_argument('--hold-ms', type=int, default=300, help='Capture time per cycle (100..30000 ms).')
    parser.add_argument('--gap-ms', type=int, default=0, help='Pause between cycles (0..60000 ms).')
    args = parser.parse_args()
    if not 100 <= args.hold_ms <= 30000 or not 0 <= args.gap_ms <= 60000:
        parser.error('Use a 100..30000 ms hold and a 0..60000 ms gap')
    app = Path(args.app).resolve()
    exe = str(app / 'Contents/MacOS/whisperpunk')
    recorder_commands = {exe + ' --record-worker', exe + ' --record-worker --prepared-recorder', str(app / 'Contents/MacOS/whisperpunk-asr') + ' --record', str(app / 'Contents/MacOS/whisperpunk-asr') + ' --record-service'}
    if not Path(exe).is_file():
        parser.error('Choose a built Selflayer app bundle')
    with tempfile.TemporaryDirectory(prefix='whisperpunk-microphone-') as directory:
        report = str(Path(directory) / 'result.json')
        stderr = Path(directory) / 'stderr'
        launcher = subprocess.Popen([
            'open', '-W', '-n', '--stdout', str(Path(directory) / 'stdout'), '--stderr', str(stderr),
            str(app), '--args', '--check-microphone', str(args.cycles), '--microphone-report', report,
            '--microphone-hold-ms', str(args.hold_ms), '--microphone-gap-ms', str(args.gap_ms),
            *(['--microphone-cancel-between'] if args.cancel_between else []),
        ])
        frozen = None
        children = set()
        deadline = time.monotonic() + max(30, args.cycles * (14 + (args.hold_ms + args.gap_ms) / 1000))
        try:
            while not Path(report).exists():
                rows = processes()
                for pid, (parent, command) in rows.items():
                    if command in recorder_commands and report in rows.get(parent, (0, ''))[1]:
                        children.add(pid)
                        if args.stall and frozen is None:
                            os.kill(pid, signal.SIGSTOP)
                            frozen = pid
                if time.monotonic() >= deadline:
                    raise RuntimeError('Microphone check exceeded its deadline')
                time.sleep(.015 if args.stall else .05)
            launcher.wait(timeout=3)
            result = json.loads(Path(report).read_text())
            if args.stall:
                result['forced_stall_pid'] = frozen
                result['recorder_pids'] = sorted(children)
                result['stalled_process_reaped'] = frozen not in processes()
                if frozen is None or len(children) < 2 or not result['stalled_process_reaped']:
                    raise RuntimeError('The frozen recorder was not replaced and reaped')
            print(json.dumps(result, indent=2))
            if not result['microphone']:
                raise RuntimeError(result.get('error', 'Microphone check failed'))
        finally:
            # Only processes from this uniquely named diagnostic invocation.
            # Never interrupt a normal dictation or an unrelated app instance.
            rows = processes()
            for pid, (parent, command) in rows.items():
                owned = command.startswith(exe + ' ') and report in command
                owned_child = command in recorder_commands and report in rows.get(parent, (0, ''))[1]
                if owned or owned_child:
                    try:
                        if pid == frozen:
                            os.kill(pid, signal.SIGCONT)
                        os.kill(pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
            if launcher.poll() is None:
                launcher.terminate()


if __name__ == '__main__':
    main()
