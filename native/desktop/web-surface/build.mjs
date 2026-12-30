// The helper has its own platform event loop. Do not link GTK into the GPUI process.
import { execFileSync } from 'node:child_process'
import { join } from 'node:path'
import process from 'node:process'

export function buildWebSurface(output, platform = process.platform) {
  if (platform === 'win32') return
  const mac = platform === 'darwin'
  const flags = mac
    ? [
        '-mmacosx-version-min=13.0',
        '-fobjc-arc',
        '-fblocks',
        '-framework',
        'AppKit',
        '-framework',
        'Foundation',
        '-framework',
        'WebKit',
      ]
    : execFileSync('pkg-config', ['--cflags', '--libs', 'webkit2gtk-4.1'], { encoding: 'utf8' })
        .trim()
        .split(/\s+/)
  execFileSync(
    mac ? 'clang' : 'cc',
    [
      '-O2',
      '-std=gnu11',
      '-Wall',
      mac ? 'macos.m' : 'linux.c',
      ...flags,
      '-o',
      join(output, 'kettu-web-surface'),
    ],
    { cwd: import.meta.dirname, stdio: 'inherit' },
  )
}
