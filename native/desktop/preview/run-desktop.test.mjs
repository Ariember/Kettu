import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdir, mkdtemp, readFile, rm, stat, utimes, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { createInterface } from 'node:readline'
import process from 'node:process'
import { test } from 'node:test'
import { promisify } from 'node:util'

const run = promisify(execFile)

test(
  'the Windows Cargo runner leaves the build writable and preserves restart images',
  { skip: process.platform !== 'win32', timeout: 60_000 },
  async (t) => {
    const root = await mkdtemp(join(tmpdir(), 'kettu runner-'))
    t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }))
    const manifest = join(root, 'Cargo.toml')
    const source = join(root, 'main.rs')
    await writeFile(
      manifest,
      `[package]
name = "probe"
version = "0.0.1"
edition = "2024"
[[bin]]
name = "probe"
path = "main.rs"
[profile.dev]
debug = 0
[workspace]
`,
    )
    const program = (version) =>
      writeFile(
        source,
        `fn main() {
    println!("{}", std::env::current_exe().unwrap().display());
    println!("${version} {}", std::env::args().nth(1).unwrap());
    if std::env::args().any(|arg| arg == "--wait") {
        std::io::stdin().read_line(&mut String::new()).unwrap();
    }
    if std::env::args().any(|arg| arg == "--fail") { std::process::exit(27); }
}`,
      )
    const options = { cwd: dirname(import.meta.dirname), windowsHide: true }
    const args = [
      'run',
      '--offline',
      '--config',
      'dev-runner.toml',
      '--manifest-path',
      manifest,
      '--target-dir',
      join(root, 'target'),
      '--',
      'with spaces',
    ]
    const output = join(root, 'target', 'debug')
    const host = 'gpui-html-script-host.exe'
    await mkdir(output, { recursive: true })
    await writeFile(join(output, host), 'old helper')
    await program('old')
    const child = spawn('cargo', [...args, '--wait'], options)
    let diagnostics = ''
    child.stderr.on('data', (chunk) => (diagnostics += chunk))
    const exit = once(child, 'close')
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
    let old
    let idle
    try {
      old = (await lines.next()).value
      assert.equal((await lines.next()).value, 'old with spaces')
      await utimes(dirname(old), 1, 1)
      await writeFile(join(output, host), 'updated helper')
      await program('updated')
      const { stdout } = await run('cargo', args, options)
      const [image, message] = stdout.trim().split(/\r?\n/)
      assert.equal(message, 'updated with spaces')
      assert.notEqual(image, old)
      assert.equal(await readFile(join(dirname(old), host), 'utf8'), 'old helper')
      assert.equal(await readFile(join(dirname(image), host), 'utf8'), 'updated helper')
      assert.equal(child.exitCode, null)
      await stat(old)
      idle = dirname(image)
      await utimes(idle, 1, 1)
    } finally {
      child.stdin.end()
      assert.deepEqual(await exit, [0, null], diagnostics)
    }
    await assert.rejects(run('cargo', [...args, '--fail'], options), { code: 27 })
    await stat(old)
    await assert.rejects(stat(idle), { code: 'ENOENT' })
  },
)
