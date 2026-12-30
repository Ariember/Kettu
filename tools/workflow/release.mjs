// @ts-check
import { execFileSync } from 'node:child_process'
import { appendFileSync, readdirSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'

/**
 * Builds can finish before the push checks. Only the push for this exact commit can qualify it.
 * @param {NodeJS.ProcessEnv} env
 * @param {(args: string[]) => string} run
 * @param {() => Promise<void>} wait
 */
export async function checkCi(env, run, wait = () => delay(30_000)) {
  const { GITHUB_SHA: sha } = env
  if (!sha || !/^[a-f0-9]{40}$/.test(sha)) throw new Error('Missing or invalid build commit')
  const path = 'repos/{owner}/{repo}/actions/workflows/ci.yml/runs'
  for (;;) {
    const response = run(['api', `${path}?branch=main&event=push&head_sha=${sha}&per_page=1`])
    const ci = JSON.parse(response).workflow_runs[0]
    if (ci?.head_sha !== sha || ci.head_branch !== 'main' || ci.event !== 'push') {
      throw new Error(`No main push CI run for ${sha}`)
    }
    if (ci.status === 'completed') {
      if (ci.conclusion !== 'success')
        throw new Error(`CI ended with ${ci.conclusion}: ${ci.html_url}`)
      return ci.html_url
    }
    await wait()
  }
}

/** @param {NodeJS.ProcessEnv} env */
export function releasePlan(env) {
  const { GITHUB_REF, VERSION = '', TARGET, CHANNEL, PUBLISH } = env
  if (GITHUB_REF !== 'refs/heads/main') throw new Error('Run Release from main')
  if (VERSION && !/^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/.test(VERSION)) {
    throw new Error('Enter a version like 1.2.3 without the v prefix')
  }
  if (!['true', 'false'].includes(PUBLISH ?? '') || (!VERSION && PUBLISH === 'true')) {
    throw new Error('Publishing requires a version')
  }
  if (CHANNEL !== 'stable' && CHANNEL !== 'beta') throw new Error('Unknown release channel')

  // Each runner packages its own Node runtime and Rust host kernel.
  const runners = {
    'win32-x64': env.WINDOWS_RUNNER || 'windows-latest',
    'win32-arm64': 'windows-11-arm',
    'darwin-arm64': env.MACOS_RUNNER || 'macos-latest',
    'darwin-x64': env.MACOS_INTEL_RUNNER || 'macos-26-intel',
    'linux-x64': env.LINUX_RUNNER || 'ubuntu-24.04',
    'linux-arm64': env.LINUX_ARM_RUNNER || 'ubuntu-24.04-arm',
  }
  const full = TARGET === 'full-signed'
  if (full && env.HAS_SIGNING_KEY !== 'true') {
    throw new Error('full-signed requires UPDATE_SIGNING_KEY. Choose all for desktop installers.')
  }
  const include = Object.entries(runners)
    .filter(([target]) => full || TARGET === 'all' || target === TARGET)
    .map(([target, os]) => ({ target, os }))
  if (!include.length) throw new Error('Unknown desktop target')
  return { include }
}

/**
 * Native desktop installer filename for a build target and version.
 * @param {string} target
 * @param {string} version
 */
export function installerArtifact(target, version) {
  if (!/^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/.test(version)) {
    throw new Error(`Invalid installer version: ${version}`)
  }
  switch (target) {
    case 'win32-x64':
      return `Oinas-${version}-x64-setup.exe`
    case 'win32-arm64':
      return `Oinas-${version}-arm64-setup.exe`
    case 'darwin-arm64':
      return `Oinas-${version}-arm64.dmg`
    case 'darwin-x64':
      return `Oinas-${version}-x64.dmg`
    case 'linux-x64':
      return `Oinas-${version}-amd64.deb`
    case 'linux-arm64':
      return `Oinas-${version}-arm64.deb`
    default:
      throw new Error(`Unknown desktop target: ${target}`)
  }
}

/**
 * A retry can finish an interrupted upload, but changing platforms in a draft
 * would leave old binaries next to the new checksums.
 * @param {NodeJS.ProcessEnv} env
 * @param {string[]} files
 * @param {(args: string[]) => string} run
 */
export function uploadRelease(env, files, run) {
  const { VERSION, GITHUB_SHA, CHANNEL, NOTES, PUBLISH } = env
  if (!VERSION || !GITHUB_SHA || !files.includes('sha256sums.txt')) {
    throw new Error('Missing release version, commit or checksums')
  }
  const tag = 'v' + VERSION
  const paths = files.map((name) => 'release/' + name)
  // A failed API request must stop the run, even when creating the first release.
  const history = run([
    'api',
    '--paginate',
    'repos/{owner}/{repo}/releases?per_page=100',
    '--jq',
    '.[] | {tag: .tag_name, draft, prerelease, assets: [.assets[].name]} | @json',
  ])
  /** @type {{tag: string, draft: boolean, prerelease: boolean, assets: string[]}[]} */
  const releases = history ? history.split(/\r?\n/).map((line) => JSON.parse(line)) : []
  const previous = releases.find((release) => release.tag === tag)
  if (previous && !previous.draft) throw new Error('Already published. Choose a new version.')
  if (previous?.assets.some((name) => !files.includes(name))) {
    throw new Error('The draft has other assets. Review it or choose another version.')
  }
  // Keep the warning on beta builds and the first stable release under the new name.
  const hasStableOinas = releases.some(
    ({ draft, prerelease, assets }) =>
      !draft && !prerelease && assets.some((name) => name.startsWith('Oinas-')),
  )
  const notice = hasStableOinas
    ? ''
    : [
        '> [!IMPORTANT]',
        '> **从 Kettu GPUI 升级前请备份数据。** Oinas 使用全新的数据目录，不会自动迁移设置、会话或项目列表。旧目录和项目文件会保留。',
        '>',
        '> **Back up your data before upgrading from Kettu GPUI.** Oinas starts with a new profile. Settings, sessions and the project list do not transfer automatically. Your old profile and project files stay in place.',
        '>',
        '> Windows: `%APPDATA%\\Kettu GPUI Dev` → `%APPDATA%\\Oinas`',
        '',
        '',
      ].join('\n')
  const notes = NOTES?.trim() || 'Install Oinas using the installer for your platform.'
  const signing = files.some((name) => name.endsWith('.dmg'))
    ? 'Desktop installers are unsigned. The macOS app is ad-hoc signed and not notarized.'
    : 'Desktop installers are unsigned.'
  const options = [
    '--target',
    GITHUB_SHA,
    '--title',
    'Oinas ' + VERSION,
    '--notes',
    `${notice}Independent desktop build from ${env.GITHUB_REPOSITORY}. ${signing}\n\n${notes}`,
    '--prerelease=' + (CHANNEL === 'beta'),
  ]
  if (previous) {
    run(['release', 'edit', tag, ...options])
    run(['release', 'upload', tag, ...paths, '--clobber'])
  } else {
    run(['release', 'create', tag, '--draft', ...options, ...paths])
  }
  if (PUBLISH === 'true') run(['release', 'edit', tag, '--draft=false'])
}

/** @param {string[]} args */
function gh(args) {
  return execFileSync('gh', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }).trim()
}

if (import.meta.main) {
  const { GITHUB_OUTPUT } = process.env
  if (process.argv[2] === 'plan' && GITHUB_OUTPUT) {
    const matrix = releasePlan(process.env)
    appendFileSync(GITHUB_OUTPUT, `matrix=${JSON.stringify(matrix)}\n`)
  } else if (process.argv[2] === 'check-ci') {
    console.log('Passed CI:', await checkCi(process.env, gh))
  } else if (process.argv[2] === 'upload') {
    uploadRelease(process.env, readdirSync('release'), gh)
  } else {
    throw new Error('Expected plan, check-ci or upload with the GitHub Actions release environment')
  }
}
