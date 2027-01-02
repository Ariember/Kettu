import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { copyFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { test } from 'node:test'
import { promisify } from 'node:util'

const run = promisify(execFile)

test('desktop checks reuse the Cargo harness and propagate failures from both runs', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'desktop tests-'))
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }))
  const options = {
    cwd: root,
    windowsHide: true,
    env: { ...process.env, CARGO_NET_OFFLINE: 'true', CARGO_TARGET_DIR: join(root, 'build') },
  }
  await mkdir(join(root, 'preview'))
  for (const name of ['test-executable.mjs', 'package-html.mjs']) {
    await copyFile(join(import.meta.dirname, name), join(root, 'preview', name))
  }
  await writeFile(
    join(root, 'Cargo.toml'),
    `[package]
name = "kettu-desktop"
version = "0.0.0"
edition = "2024"
[features]
visual-tests = []
[workspace]
`,
  )
  await mkdir(join(root, 'src'))
  await writeFile(
    join(root, 'src/main.rs'),
    `fn main() {}
#[test] fn regular() { assert!(std::env::var_os("FAIL_REGULAR").is_none()); }
#[test] #[ignore] fn webview() {}
#[test] #[ignore] fn failing() { panic!("browser failure"); }
#[cfg(feature = "visual-tests")]
#[test] #[ignore] fn quickjs() {
    let name = format!("gpui-html-script-host{}", std::env::consts::EXE_SUFFIX);
    let helper = std::env::current_exe().unwrap().with_file_name(name);
    assert_eq!(std::fs::read_to_string(helper).unwrap(), "helper");
}
`,
  )
  await run('cargo', ['generate-lockfile'], options)
  const check = (name, env = {}) =>
    run(process.execPath, ['preview/test-executable.mjs', name, '--ignored'], {
      ...options,
      env: { ...options.env, ...env },
    })
  const { stdout } = await check('webview')
  assert.match(stdout, /test regular \.\.\. ok/)
  assert.match(stdout, /test webview \.\.\. ok/)
  await assert.rejects(check('webview', { FAIL_REGULAR: '1' }), (error) => {
    assert.match(error.stdout, /test regular \.\.\. FAILED/)
    assert.doesNotMatch(error.stdout, /test webview \.\.\. ok/)
    return true
  })
  await assert.rejects(check('failing'), { stdout: /test failing \.\.\. FAILED/ })
  await writeFile(join(root, 'helper'), 'helper')
  const visual = await run(
    process.execPath,
    [
      '--input-type=module',
      '-e',
      `import { testDesktop } from './preview/test-executable.mjs'
       await testDesktop(['quickjs', '--include-ignored'], 'helper')`,
    ],
    options,
  )
  assert.match(visual.stdout, /test quickjs \.\.\. ok/)
  assert.doesNotMatch(visual.stdout, /test regular/)
})
