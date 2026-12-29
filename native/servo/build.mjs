import { execFile, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { createReadStream, createWriteStream } from 'node:fs'
import { cp, mkdir, readFile, readdir, rename, rm, stat, writeFile } from 'node:fs/promises'
import { basename, delimiter, dirname, join, resolve } from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { pipeline } from 'node:stream/promises'
import { promisify } from 'node:util'

const run = promisify(execFile)
const crate = import.meta.dirname
const windows = process.platform === 'win32'
const work = { cwd: crate, windowsHide: true, maxBuffer: 64 * 1024 * 1024 }
const sdkCache = join(crate, 'target', 'sdk')
const version = '1.26.11'
const installers = [
  [
    'gstreamer-1.0-msvc-x86_64-',
    '31cbc21fa0950b5c1e79c80959b2799805cb05a7a35953a13a9f790776137605',
  ],
  [
    'gstreamer-1.0-devel-msvc-x86_64-',
    'af0a0720692052aaf5fb0cf2847ef34a87016ef0f914328d516f049e6c86f587',
  ],
]

async function info(path) {
  try {
    return await stat(path)
  } catch (error) {
    if (error.code !== 'ENOENT') throw error
  }
}

async function digest(path) {
  const hash = createHash('sha256')
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  return hash.digest('hex')
}

async function verify(path, expected) {
  if ((await digest(path)) !== expected) throw new Error('Checksum mismatch for ' + basename(path))
}

// Administrative extraction unpacks both MSIs under target without installing
// anything into Program Files or changing the machine's environment.
async function gstreamer(target, env) {
  const arm = target.startsWith('aarch64-')
  const variable = 'GSTREAMER_1_0_ROOT_MSVC_' + (arm ? 'ARM64' : 'X86_64')
  if (env[variable]) return resolve(env[variable])
  if (arm) throw new Error('Set ' + variable + ' to the native MSVC GStreamer SDK')
  const base = join(sdkCache, 'gstreamer')
  const root = join(base, 'PFiles64', 'gstreamer', '1.0', 'msvc_x86_64')
  if (
    (await info(join(root, 'bin', 'pkg-config.exe'))) &&
    (await info(join(root, 'lib', 'pkgconfig', 'gstreamer-1.0.pc')))
  )
    return root

  await mkdir(sdkCache, { recursive: true })
  for (const [prefix, expected] of installers) {
    const name = prefix + version + '.msi'
    const file = join(sdkCache, name)
    if (await info(file)) {
      await verify(file, expected)
    } else {
      const url = 'https://gstreamer.freedesktop.org/pkg/windows/' + version + '/msvc/' + name
      process.stdout.write('Downloading ' + name + '\n')
      const response = await globalThis.fetch(url)
      if (!response.ok) throw new Error('GStreamer download failed with HTTP ' + response.status)
      const temp = file + '.' + process.pid + '.part'
      try {
        await pipeline(response.body, createWriteStream(temp, { flags: 'wx' }))
        await verify(temp, expected)
        await rename(temp, file)
      } finally {
        await rm(temp, { force: true })
      }
    }
    await run('msiexec.exe', ['/a', file, '/qn', '/norestart', 'TARGETDIR=' + base], work)
  }
  return root
}

async function windowsEnvironment(target, env) {
  const sdk = await gstreamer(target, env)
  const llvm = env.LIBCLANG_PATH || join(env.ProgramFiles || 'C:\\Program Files', 'LLVM', 'bin')
  const bin = join(sdk, 'bin')
  const path = Object.keys(env).find((key) => key.toUpperCase() === 'PATH') || 'PATH'
  env[path] = [bin, llvm, env[path]].join(delimiter)
  if (await info(join(llvm, 'libclang.dll'))) env.LIBCLANG_PATH = llvm.replaceAll('\\', '/')
  // MSVC 14.52+ STL headers reject older libclang versions in bindgen with STL1000.
  const stlFlag = '-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH'
  if (!env.BINDGEN_EXTRA_CLANG_ARGS?.includes(stlFlag)) {
    env.BINDGEN_EXTRA_CLANG_ARGS = [env.BINDGEN_EXTRA_CLANG_ARGS, stlFlag].filter(Boolean).join(' ')
  }
  env.PKG_CONFIG = join(bin, 'pkg-config.exe')
  env.PKG_CONFIG_PATH = join(sdk, 'lib', 'pkgconfig')
  if (!(await info(env.PKG_CONFIG)))
    throw new Error('Missing GStreamer development tools in ' + sdk)
  return sdk
}

async function testRenderer(release, env, output) {
  const path = Object.keys(env).find((key) => key.toUpperCase() === 'PATH') || 'PATH'
  const args = ['test', '--locked']
  if (release) args.push('--release')
  const child = spawn('cargo', args, {
    ...work,
    env: { ...env, [path]: [output, env[path]].join(delimiter) },
    stdio: 'inherit',
  })
  const status = await new Promise((resolve, reject) => {
    child.once('error', reject)
    child.once('close', resolve)
  })
  if (status !== 0) throw new Error('Servo tests failed')
}

async function compile(release, env) {
  const args = ['build', '--locked', '--message-format=json-render-diagnostics']
  if (release) args.push('--release')
  const child = spawn('cargo', args, { ...work, env, stdio: ['ignore', 'pipe', 'inherit'] })
  const done = new Promise((resolve, reject) => {
    child.once('error', reject)
    child.once('close', resolve)
  })
  let binary
  let angle
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity })
  for await (const line of lines) {
    const event = JSON.parse(line)
    if (event.reason === 'compiler-artifact' && event.target.name === 'kettu-servo') {
      binary = event.executable
    }
    if (event.reason === 'build-script-executed' && event.package_id.includes('#mozangle@')) {
      angle = event.out_dir
    }
  }
  if ((await done) !== 0 || !binary) throw new Error('Cargo failed to build kettu-servo')
  return { binary, angle }
}

async function copy(source, destination) {
  const file = join(destination, basename(source))
  if (resolve(source) === resolve(file)) return
  const existing = await info(file)
  if (existing) {
    const input = await stat(source)
    if (input.size === existing.size && Math.abs(input.mtimeMs - existing.mtimeMs) < 1) return
  }
  await cp(source, file, { preserveTimestamps: true })
}

// Servo loads a fixed set of media plugins by filename. Include only these
// modules and the transitive DLLs imported by them and the renderer.
async function windowsFiles({ binary, angle }, sdk, packages, env) {
  if (!angle) throw new Error('Cargo did not report the ANGLE output directory')
  const servo = dirname(packages.find((pkg) => pkg.name === 'servo').manifest_path)
  const files = [binary, join(angle, 'libEGL.dll'), join(angle, 'libGLESv2.dll')]
  for (const list of ['common', 'windows']) {
    const pluginList = await readFile(
      join(servo, 'gstreamer_plugin_lists', list + '.rs.in'),
      'utf8',
    )
    for (const [, plugin] of pluginList.matchAll(/^"(gst[a-z0-9_]+)"/gim)) {
      files.push(join(sdk, 'lib', 'gstreamer-1.0', plugin + '.dll'))
    }
  }
  const bin = join(sdk, 'bin')
  const available = new Map(
    (await readdir(bin))
      .filter((name) => /\.dll$/i.test(name))
      .map((name) => [name.toLowerCase(), name]),
  )
  let offset = 0
  while (offset < files.length) {
    const batch = files.slice(offset, offset + 32)
    offset += batch.length
    const { stdout } = await run('llvm-readobj.exe', ['--coff-imports', ...batch], { ...work, env })
    for (const [, library] of stdout.matchAll(/^\s*Name: ([^\r\n]+\.dll)\s*$/gim)) {
      const name = available.get(library.toLowerCase())
      if (name) {
        files.push(join(bin, name))
        available.delete(library.toLowerCase())
      }
    }
  }
  return files
}

// Like the Windows desktop runner, keep Cargo's executable free to relink
// while a tab is open. All active pages of this build share the same image.
async function stageDevelopmentImage(binary, output) {
  const id = await digest(binary)
  const name = 'kettu-servo-' + id + '.exe'
  const image = join(output, name)
  if (!(await info(image))) {
    const temp = image + '.' + process.pid + '.part'
    try {
      await cp(binary, temp)
      await rename(temp, image)
    } finally {
      await rm(temp, { force: true })
    }
  }
  const pointer = join(output, 'kettu-servo.image')
  const temp = pointer + '.' + process.pid
  await writeFile(temp, id)
  await rename(temp, pointer)
  for (const file of await readdir(output)) {
    if (file === name || !/^kettu-servo-[0-9a-f]{64}\.exe$/.test(file)) continue
    try {
      await rm(join(output, file), { force: true })
    } catch (error) {
      // A previous run may still have this exact image mapped.
      if (!['EBUSY', 'EPERM', 'EACCES'].includes(error.code)) throw error
    }
  }
}

export async function buildServo({ release = false, destination, test = false } = {}) {
  const env = { ...process.env }
  const { stdout: rustc } = await run('rustc', ['-vV'], work)
  const target = env.CARGO_BUILD_TARGET || rustc.match(/^host: (.+)$/m)?.[1]
  if (!target) throw new Error('Missing Rust target for Servo')
  const sdk = windows && (await windowsEnvironment(target, env))
  const build = await compile(release, env)
  const { stdout } = await run(
    'cargo',
    ['metadata', '--locked', '--offline', '--format-version=1', '--filter-platform', target],
    { ...work, env },
  )
  const metadata = JSON.parse(stdout)
  const files = windows ? await windowsFiles(build, sdk, metadata.packages, env) : [build.binary]
  const output = join(crate, 'target', release ? 'release' : 'debug')
  for (const dir of new Set([output, destination].filter(Boolean))) {
    await mkdir(dir, { recursive: true })
    for (const file of files) await copy(file, dir)
  }
  if (windows && !destination) await stageDevelopmentImage(build.binary, output)
  if (windows && destination) {
    const notices = join(destination, 'licenses')
    const angle = dirname(metadata.packages.find((pkg) => pkg.name === 'mozangle').manifest_path)
    await mkdir(notices, { recursive: true })
    await cp(join(angle, 'gfx', 'angle', 'checkout', 'LICENSE'), join(notices, 'LICENSE-ANGLE'))
    await cp(join(sdk, 'share', 'licenses'), join(notices, 'gstreamer'), { recursive: true })
    await copy(join(sdk, 'share', 'versions.txt'), notices)
  }
  if (test) await testRenderer(release, env, output)
  return metadata
}

if (process.argv[1] && resolve(process.argv[1]) === import.meta.filename) {
  await buildServo({
    release: process.argv.includes('--release'),
    test: process.argv.includes('--test'),
  })
}
