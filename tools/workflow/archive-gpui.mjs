// @ts-check
// Archive the complete directory before artifact upload so Unix executables keep their modes.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import {
  accessSync,
  constants,
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const target = `${process.platform}-${process.arch}`
assert.equal(target, process.argv[2], 'The runner must match the desktop target')
const name = `Kettu-GPUI-${target}`
const windows = process.platform === 'win32'
const suffix = windows ? '.exe' : ''
const archive = join('dist', name + (windows ? '.zip' : '.tar.gz'))

// package:gpui appends a suffix if the destination already exists. Never ship a stale copy.
const packages = readdirSync('dist', { withFileTypes: true }).filter(
  (entry) => entry.isDirectory() && entry.name.startsWith(name),
)
assert.deepEqual(
  packages.map((entry) => entry.name),
  [name],
  'Expected one fresh desktop package',
)
assert(!existsSync(archive), `Archive already exists: ${archive}`)
execFileSync('tar', [windows ? '-acf' : '-czf', archive, '-C', 'dist', name], {
  env: { ...process.env, COPYFILE_DISABLE: '1' },
})

// Check the extracted copy outside the checkout without opening a window or starting a host.
const stage = mkdtempSync(join(tmpdir(), 'kettu-gpui-'))
try {
  execFileSync('tar', ['-xf', archive, '-C', stage])
  const desktop = join(stage, name)
  for (const entry of readdirSync(desktop, { recursive: true, withFileTypes: true })) {
    assert.doesNotMatch(entry.name, /^(?:electron(?:\.exe|\.app)?|chrome_elf\.dll|.*\.asar)$/i)
  }
  const runtime = join(desktop, 'runtime')
  const pty = join(runtime, 'node_modules/node-pty')
  for (const file of [
    'LICENSE',
    'LICENSE-EXCEPTION',
    'rust-notices.txt',
    'runtime/LICENSE-node',
    'runtime/third-party-notices.txt',
    'runtime/node_modules/node-pty/LICENSE',
    ...(windows ? ['runtime/node_modules/node-pty/LICENSE-winpty'] : []),
    'runtime/desktop.cjs',
    'runtime/thread-worker.cjs',
    'runtime/usage-worker.cjs',
    'runtime/session-router.cjs',
    'runtime/agy-worker.cjs',
    'runtime/cline-host.cjs',
  ]) {
    const stat = statSync(join(desktop, file))
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${file}`)
  }

  const { version } = JSON.parse(readFileSync('package.json', 'utf8'))
  const executable = join(desktop, 'Kettu' + suffix)
  const output = execFileSync(executable, ['--version'], { cwd: desktop, encoding: 'utf8' })
  assert.equal(output.trim(), `Kettu GPUI ${version} (standalone)`)

  // Windows loads its native binding lazily, so require it explicitly on the packaged Node.
  const prebuilt = join(pty, 'prebuilds', target)
  const binaries = existsSync(prebuilt) ? prebuilt : join(pty, 'build/Release')
  if (process.platform === 'darwin') accessSync(join(binaries, 'spawn-helper'), constants.X_OK)
  const binding = join(binaries, windows ? 'conpty.node' : 'pty.node')
  const nodeTarget = execFileSync(
    join(runtime, 'node' + suffix),
    [
      '--no-global-search-paths',
      '-r',
      pty,
      '-r',
      binding,
      '-p',
      "process.platform + '-' + process.arch",
    ],
    {
      cwd: runtime,
      encoding: 'utf8',
      env: { ...process.env, NODE_OPTIONS: undefined, NODE_PATH: undefined },
    },
  )
  assert.equal(nodeTarget.trim(), target)
  console.log(`Verified ${archive}`)
} finally {
  rmSync(stage, { recursive: true, force: true, maxRetries: 3 })
}
