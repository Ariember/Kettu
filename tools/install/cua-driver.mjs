// @ts-check
// Fetches Cua Driver's `cua-driver` program, which computer use runs, for one platform and
// architecture into resources/cua-driver/, with Cua's license and third-party notices for the
// notices file. Every download is pinned to the release and checked against its SHA-256 before it
// is used, and nothing downloaded is run. The release run calls it before the build; in a checkout,
// `pnpm fetch:cua-driver`. No dependencies beyond the system's tar, and lipo on macOS.
//
// Usage: node tools/install/cua-driver.mjs [--platform darwin|win32|linux] [--arch arm64|x64]

import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'

import { NOTICES, PROGRAMS, RELEASE, VERSION } from './cua-driver-release.mjs'

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..')
const out = join(root, 'resources', 'cua-driver')

/** @param {Buffer} bytes */
function sha256(bytes) {
  return createHash('sha256').update(bytes).digest('hex')
}

/**
 * The bytes at `url`, refused unless they hash to `expected`.
 * @param {string} url
 * @param {string} expected
 */
async function download(url, expected) {
  const response = await fetch(url)
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`)
  const bytes = Buffer.from(await response.arrayBuffer())
  const actual = sha256(bytes)
  if (actual !== expected) throw new Error(`${url}: SHA-256 ${actual}, expected ${expected}`)
  return bytes
}

/**
 * @param {string} command
 * @param {string[]} args
 */
function run(command, args) {
  const result = spawnSync(command, args, { stdio: 'inherit' })
  if (result.error) throw result.error
  if (result.status !== 0) throw new Error(`${command} ${args.join(' ')} exited ${result.status}`)
}

/** @param {string} path */
async function exists(path) {
  return stat(path).then(
    () => true,
    () => false,
  )
}

const { values } = parseArgs({
  options: { platform: { type: 'string' }, arch: { type: 'string' } },
})
const platform = values.platform ?? process.platform
const arch = values.arch ?? process.arch
const key = `${platform}-${arch}`
const program = PROGRAMS[key]
if (!program) throw new Error(`Cua Driver ${VERSION} has no program for ${key}`)
const name = platform === 'win32' ? 'cua-driver.exe' : 'cua-driver'
const stamp = `${VERSION} ${key}\n`
const stampFile = join(out, 'version')
const sourceFile = join(out, 'source-archive')
const binaryDigestFile = join(out, 'binary.sha256')

if (
  (await exists(join(out, name))) &&
  (await exists(sourceFile)) &&
  (await exists(binaryDigestFile)) &&
  sha256(await readFile(sourceFile)) === program.sha256 &&
  sha256(await readFile(join(out, name))) === (await readFile(binaryDigestFile, 'utf8')).trim() &&
  (
    await Promise.all(
      NOTICES.map(
        async ({ file, sha256: hash }) =>
          (await exists(join(out, file))) && sha256(await readFile(join(out, file))) === hash,
      ),
    )
  ).every(Boolean) &&
  (await readFile(stampFile, 'utf8').catch(() => '')) === stamp
) {
  console.log(`Cua Driver ${VERSION} for ${key} is already in ${out}`)
} else {
  const work = await mkdtemp(join(tmpdir(), 'kettu-cua-driver-'))
  try {
    const archive = join(work, program.asset)
    await writeFile(archive, await download(`${RELEASE}/${program.asset}`, program.sha256))
    const unpacked = join(work, 'unpacked')
    await mkdir(unpacked)
    // bsdtar, which macOS and Windows ship as tar, reads the Windows zip too.
    run('tar', ['-xf', archive, '-C', unpacked, name])
    const extracted = join(unpacked, name)
    if (!(await exists(extracted))) throw new Error(`${program.asset} holds no ${name}`)
    await rm(out, { recursive: true, force: true })
    await mkdir(out, { recursive: true })
    const target = join(out, name)
    if (program.lipo && process.platform === 'darwin') {
      run('lipo', [extracted, '-thin', program.lipo, '-output', target])
      // Cutting the program voids Cua's signature; packaging signs it again with the app.
      run('codesign', ['--force', '--sign', '-', target])
    } else {
      await copyFile(extracted, target)
    }
    await chmod(target, 0o755)
    for (const notice of NOTICES) {
      await writeFile(join(out, notice.file), await download(notice.url, notice.sha256))
    }
    // GPUI packages are assembled offline. Keep the pinned archive outside the
    // package so the packager can recheck it before including the program.
    await copyFile(archive, sourceFile)
    await writeFile(binaryDigestFile, sha256(await readFile(target)) + '\n')
    await writeFile(stampFile, stamp)
    console.log(`Fetched Cua Driver ${VERSION} for ${key} into ${out}`)
  } finally {
    await rm(work, { recursive: true, force: true })
  }
}
