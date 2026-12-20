// Verified, offline hand-off from tools/install/cua-driver.mjs to the desktop package.
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { lstat, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { NOTICES, PROGRAMS, VERSION } from '../../../tools/install/cua-driver-release.mjs'

function hash(bytes) {
  return createHash('sha256').update(bytes).digest('hex')
}

async function directory(path) {
  try {
    const info = await lstat(path)
    if (!info.isDirectory() || info.isSymbolicLink())
      throw new Error('Cua Driver directory is not a regular directory')
    return true
  } catch (error) {
    if (error.code === 'ENOENT') return false
    throw error
  }
}
async function regular(path, maxBytes = 256 * 1024 * 1024) {
  const meta = await lstat(path)
  if (
    !meta.isFile() ||
    meta.isSymbolicLink() ||
    meta.nlink !== 1 ||
    meta.size <= 0 ||
    meta.size > maxBytes
  )
    throw new Error('Invalid Cua Driver distribution file')
  return readFile(path)
}

function expected(platform, arch) {
  const key = platform + '-' + arch
  const archive = PROGRAMS[key]
  if (!archive) throw new Error('Unsupported Cua Driver build target')
  return {
    archive: archive.sha256,
    stamp: VERSION + ' ' + key + '\n',
    notices: NOTICES,
    name: platform === 'win32' ? 'cua-driver.exe' : 'cua-driver',
  }
}

async function installation(directoryPath, release) {
  const files = new Map()
  const version = await regular(join(directoryPath, 'version'), 256)
  if (version.toString('utf8') !== release.stamp)
    throw new Error('Unexpected Cua Driver version or platform')
  files.set('version', version)
  for (const notice of release.notices) {
    const bytes = await regular(join(directoryPath, notice.file), 16 * 1024 * 1024)
    if (hash(bytes) !== notice.sha256)
      throw new Error('Cua Driver license or third-party notice did not verify')
    files.set(notice.file, bytes)
  }
  const binary = await regular(join(directoryPath, release.name))
  const fingerprint = await regular(join(directoryPath, 'binary.sha256'), 128)
  if (hash(binary) !== fingerprint.toString('utf8').trim())
    throw new Error('Cua Driver binary changed after installation')
  files.set(release.name, binary)
  files.set('binary.sha256', fingerprint)
  return files
}

/** The launcher only accepts a regular installed executable with the exact license and notices. */
export async function verifyInstalledDriver(folder) {
  if (!(await directory(folder))) return false
  await installation(folder, expected(process.platform, process.arch))
  return true
}

/** Verifies the original archive's pinned digest before extracting the executable to memory.
 * Called with the static release descriptor, never with manifest fields read from disk. */
export async function verifiedDistribution(folder, release) {
  const files = await installation(folder, release)
  const source = await regular(join(folder, 'source-archive'))
  if (hash(source) !== release.archive) throw new Error('Cua Driver source archive did not verify')
  const tar =
    process.platform === 'win32'
      ? join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe')
      : '/usr/bin/tar'
  // Write the verified bytes to a private temporary file: Windows bsdtar needs a
  // seekable file for .zip archives and GNU tar needs it to auto-detect .tar.gz.
  const stage = await mkdtemp(join(tmpdir(), 'kettu-cua-verify-'))
  let program
  try {
    const archivePath = join(stage, 'source-archive')
    await writeFile(archivePath, source, { flag: 'wx', mode: 0o600 })
    const gzipped = source.length >= 2 && source[0] === 0x1f && source[1] === 0x8b
    program = spawnSync(tar, [gzipped ? '-xzOf' : '-xOf', archivePath, release.name], {
      windowsHide: true,
      maxBuffer: 256 * 1024 * 1024,
    })
  } finally {
    await rm(stage, { recursive: true, force: true, maxRetries: 3 })
  }
  if (program.error || program.status !== 0 || !program.stdout?.length)
    throw new Error('Could not read the verified Cua Driver archive')
  // The installed macOS executable may have been thinned and locally re-signed.
  // Distribute the original signed universal program from the verified archive.
  if (!release.stamp.includes(' darwin-') && !program.stdout.equals(files.get(release.name)))
    throw new Error('Cua Driver installation differs from the verified source')
  files.set(release.name, program.stdout)
  files.set('binary.sha256', Buffer.from(hash(program.stdout) + '\n'))
  return files
}

export async function copyCuaDriver(runtime, { root }) {
  const resources = join(root, 'resources')
  const folder = join(resources, 'cua-driver')
  if (!(await directory(resources)) || !(await directory(folder))) return false
  const release = expected(process.platform, process.arch)
  const files = await verifiedDistribution(folder, release)
  const out = join(runtime, 'cua-driver')
  await mkdir(out)
  for (const [name, bytes] of files) {
    await writeFile(join(out, name), bytes, {
      flag: 'wx',
      mode: name === release.name ? 0o755 : 0o644,
    })
  }
  return true
}
