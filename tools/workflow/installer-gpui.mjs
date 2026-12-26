// @ts-check
// Build and verify the native Windows desktop installer (NSIS setup executable):
//   Kettu-<version>-<arch>-setup.exe
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { installerArtifact } from './release.mjs'

assert.equal(process.platform, 'win32', 'Desktop installers are supported on Windows only')
const target = `${process.platform}-${process.arch}`
assert.equal(target, process.argv[2], 'The runner must match the desktop target')

const root = resolve(import.meta.dirname, '../..')
const dist = join(root, 'dist')
const pkgName = `Kettu-GPUI-${target}`
const { version } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'))
assert.match(version, /^\d+\.\d+\.\d+$/, `Expected X.Y.Z version, got ${version}`)

// package:gpui appends a suffix if the destination already exists. Never ship a stale copy.
const packages = readdirSync(dist, { withFileTypes: true }).filter(
  (entry) => entry.isDirectory() && entry.name.startsWith(pkgName),
)
assert.deepEqual(
  packages.map((entry) => entry.name),
  [pkgName],
  'Expected one fresh desktop package',
)

const sourceDir = join(dist, pkgName)
const outFile = join(dist, installerArtifact(target, version))
assert(!existsSync(outFile), `Installer already exists: ${outFile}`)

/** @param {string} dir */
function assertNoElectron(dir) {
  for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
    assert.doesNotMatch(entry.name, /^(?:electron(?:\.exe|\.app)?|chrome_elf\.dll|.*\.asar)$/i)
  }
}

/**
 * Verifies the installed executable, required notices/workers, `--version`, and host kernel.
 * @param {{ executable: string, noticesDir: string, runtime: string }} layout
 */
function verifyInstalledLayout({ executable, noticesDir, runtime }) {
  for (const file of ['LICENSE', 'LICENSE-EXCEPTION', 'rust-notices.txt']) {
    const stat = statSync(join(noticesDir, file))
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${file}`)
  }
  for (const file of [
    'LICENSE-node',
    'third-party-notices.txt',
    'kettu-host.node',
    'LICENSE-Pinara',
    'desktop.cjs',
    'live-host.cjs',
    'kettu-browser-host.exe',
    'thread-worker.cjs',
    'usage-worker.cjs',
    'session-router.cjs',
    'agy-worker.cjs',
    'cline-host.cjs',
    'plugin-host.cjs',
    'agents-cli.cjs',
    'kettu-mcp-bridge.exe',
    'quickjs.wasm',
    'device-worker.cjs',
  ]) {
    const stat = statSync(join(runtime, file))
    assert(stat.isFile() && stat.size > 0, `Expected a nonempty runtime/${file}`)
  }

  const output = execFileSync(executable, ['--version'], {
    cwd: noticesDir,
    encoding: 'utf8',
    windowsHide: true,
  })
  assert.equal(output.trim(), `Kettu GPUI ${version} (standalone)`)

  const nodeTarget = execFileSync(
    join(runtime, 'node.exe'),
    [
      '--no-global-search-paths',
      '-r',
      join(runtime, 'kettu-host.node'),
      '-p',
      "process.platform + '-' + process.arch",
    ],
    {
      cwd: runtime,
      encoding: 'utf8',
      windowsHide: true,
      env: { ...process.env, NODE_OPTIONS: undefined, NODE_PATH: undefined },
    },
  )
  assert.equal(nodeTarget.trim(), target)
}

/** @returns {string} */
function findMakensis() {
  for (const candidate of [
    process.env.MAKENSIS,
    'C:\\Program Files (x86)\\NSIS\\makensis.exe',
    'C:\\Program Files\\NSIS\\makensis.exe',
  ]) {
    if (candidate && existsSync(candidate)) return candidate
  }
  return 'makensis'
}

function buildWindowsInstaller() {
  assertNoElectron(sourceDir)
  const makensis = findMakensis()
  const script = join(root, 'build', 'installer.nsi')
  const icon = join(root, 'build', 'icon.ico')
  execFileSync(
    makensis,
    [
      `/DAPP_VERSION=${version}`,
      `/DVI_VERSION=${version}.0`,
      `/DARCH=${process.arch}`,
      `/DSOURCE_DIR=${sourceDir}`,
      `/DOUT_FILE=${outFile}`,
      `/DICON_FILE=${icon}`,
      script,
    ],
    { cwd: root, stdio: 'inherit', windowsHide: true },
  )
  const stat = statSync(outFile)
  assert(stat.isFile() && stat.size > 0, `Expected a nonempty ${outFile}`)

  // Smoke-test silent install and silent uninstall in a clean temp directory.
  const stage = mkdtempSync(join(tmpdir(), 'kettu-win-install-'))
  const installDir = join(stage, 'Kettu')
  try {
    // In NSIS, /D=<dir> must be the final argument and unquoted.
    execFileSync(outFile, ['/S', `/D=${installDir}`], { windowsHide: true })
    assertNoElectron(installDir)
    assert(statSync(join(installDir, 'Uninstall.exe')).isFile(), 'Expected Uninstall.exe')
    verifyInstalledLayout({
      executable: join(installDir, 'Kettu.exe'),
      noticesDir: installDir,
      runtime: join(installDir, 'runtime'),
    })
    // _?=<dir> forces the NSIS uninstaller to run synchronously in place.
    execFileSync(join(installDir, 'Uninstall.exe'), ['/S', `_?=${installDir}`], {
      windowsHide: true,
    })
    assert(!existsSync(join(installDir, 'Kettu.exe')), 'Uninstaller should remove Kettu.exe')
  } finally {
    rmSync(stage, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
  }
}

buildWindowsInstaller()
console.log(`Built and verified ${outFile}`)
