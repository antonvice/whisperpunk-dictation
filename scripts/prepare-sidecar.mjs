import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(dirname(fileURLToPath(import.meta.url)));

export function prepareSidecar(name) {
  const host = execFileSync('rustc', ['--print', 'host-tuple'], { encoding: 'utf8' }).trim();
  const target = process.env.TAURI_TARGET_TRIPLE ?? host;
  if (target === 'universal-apple-darwin') {
    throw new Error('Build each macOS architecture separately before creating a universal sidecar');
  }

  const debug = process.env.TAURI_ENV_DEBUG === 'true';
  const tauri = join(root, 'src-tauri');
  const output = join(tauri, 'target');
  const args = ['build', '--manifest-path', join(tauri, `${name}-sidecar`, 'Cargo.toml'), '--target-dir', output];
  if (target !== host) args.push('--target', target);
  if (!debug) args.push('--release');
  execFileSync('cargo', args, { cwd: root, stdio: 'inherit' });

  const ext = target.includes('windows') ? '.exe' : '';
  const binary = `whisperpunk-${name}`;
  const source = join(output, target === host ? '' : target, debug ? 'debug' : 'release', binary + ext);
  const destination = join(tauri, 'binaries', `${binary}-${target}${ext}`);
  mkdirSync(dirname(destination), { recursive: true });
  copyFileSync(source, destination);
  if (!ext) chmodSync(destination, 0o755);
}
