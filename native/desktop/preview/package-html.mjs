import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { copyFile, cp, mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import process from 'node:process'

const desktop = dirname(import.meta.dirname)
const hostCrate = 'gpui-html-script-host'
export const scriptHostName = hostCrate + (process.platform === 'win32' ? '.exe' : '')

function cargo(args) {
  return execFileSync('cargo', args, {
    cwd: desktop,
    windowsHide: true,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'inherit'],
    maxBuffer: 32 * 1024 * 1024,
  })
}

export function htmlVersion(metadata) {
  const root = metadata.packages.find((pkg) => pkg.name === 'kettu-desktop')
  const client = root?.dependencies.find((dep) => dep.name === 'gpui-html')
  if (!client?.source?.startsWith('registry+') || !/^=\d+\.\d+\.\d+$/.test(client.req)) {
    throw new Error('Expected an exact gpui-html registry version for the script host')
  }
  return client.req.slice(1)
}

// A running Unix desktop may still have the previous executable mapped.
export async function publishScriptHost(source, directory) {
  await mkdir(directory, { recursive: true })
  const stage = await mkdtemp(join(directory, 'html-host-'))
  try {
    const staged = join(stage, scriptHostName)
    await copyFile(source, staged)
    await rename(staged, join(directory, scriptHostName))
  } finally {
    await rm(stage, { recursive: true, force: true, maxRetries: 3 })
  }
}

export async function buildScriptHost(metadata, target, destination) {
  const version = htmlVersion(metadata)
  const client = metadata.packages.find((pkg) => pkg.name === 'gpui-html')
  if (client?.version !== version) throw new Error('Unexpected gpui-html version')
  // The helper is a binary-only crate. Cargo install ignores the paths override
  // for registry builds, so build its published, locked manifest directly.
  const registry = dirname(dirname(client.manifest_path))
  const manifest = join(registry, hostCrate + '-' + version, 'Cargo.toml')
  if (!existsSync(manifest)) cargo(['info', hostCrate + '@' + version])
  const helper = JSON.parse(
    cargo([
      'metadata',
      '--locked',
      '--format-version=1',
      '--filter-platform',
      target,
      '--manifest-path',
      manifest,
    ]),
  )
  for (const name of [hostCrate, 'gpui-html-engine', 'gpui-html-protocol']) {
    if (helper.packages.find((pkg) => pkg.name === name)?.version !== version) {
      throw new Error('Mismatched HTML preview dependency: ' + name)
    }
  }
  const build = join(metadata.target_directory, 'html-script-host', 'build')
  const binary = join(build, process.env.CARGO_BUILD_TARGET ?? '', 'release', scriptHostName)
  await buildWithHtmlMarkers({ ...helper, target_directory: build }, async (config) => {
    cargo([
      '--config',
      config,
      '--config',
      'profile.release.strip=true',
      'build',
      '--release',
      '--locked',
      '--offline',
      '--manifest-path',
      manifest,
      '--target-dir',
      build,
    ])
    return binary
  })
  await publishScriptHost(binary, destination)
  // Cargo treats the registry helper as a local root, and QuickJS ships a nested license.
  return helper.packages.map((pkg) => {
    if (pkg.name === hostCrate) return { ...pkg, source: client.source }
    if (pkg.name === 'rquickjs-sys') return { ...pkg, license_file: 'quickjs/LICENSE' }
    return pkg
  })
}

// blitz-dom embeds a list marker font without separate licensing information.
// Follow https://github.com/Ariember/gpui-html/blob/main/tools/distribution.py
export async function buildWithHtmlMarkers(metadata, build) {
  const crates = metadata.packages.filter((pkg) => pkg.name === 'blitz-dom')
  if (crates.length !== 1 || crates[0].version !== '0.2.4' || !crates[0].source) {
    throw new Error('Review the embedded list marker font for this version of blitz-dom')
  }
  const source = dirname(crates[0].manifest_path)
  const font = 'assets/moz-bullet-font.otf'
  const original = await readFile(join(source, font))
  const replacement = await readFile(join(import.meta.dirname, '../assets/gpui-html-bullet.otf'))
  await mkdir(metadata.target_directory, { recursive: true })
  const stage = await mkdtemp(join(metadata.target_directory, 'blitz-dom-'))
  try {
    await cp(join(source, 'src'), join(stage, 'src'), { recursive: true })
    await copyFile(join(source, 'Cargo.toml'), join(stage, 'Cargo.toml'))
    await mkdir(join(stage, 'assets'))
    await copyFile(join(source, 'assets/default.css'), join(stage, 'assets/default.css'))
    await writeFile(join(stage, font), replacement)
    const binary = await readFile(await build('paths=' + JSON.stringify([stage])))
    if (binary.includes(original) || !binary.includes(replacement)) {
      throw new Error('Expected only the GPUI HTML list marker font in the packaged desktop')
    }
  } finally {
    await rm(stage, { recursive: true, force: true, maxRetries: 3 })
  }
}
