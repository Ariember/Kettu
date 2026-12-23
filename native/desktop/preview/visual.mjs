// Run on an interactive desktop. The app captures its own GPUI scene and
// exits with a failure status on a missing frame or a failed interaction.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import console from 'node:console'
import { mkdirSync, mkdtempSync, readFileSync, readdirSync } from 'node:fs'
import { createRequire } from 'node:module'
import { resolve } from 'node:path'
import process from 'node:process'
import { URL, fileURLToPath } from 'node:url'
import { build } from 'vite'

const desktop = fileURLToPath(new URL('../', import.meta.url))
const root = resolve(desktop, '../..')
const options = process.argv.slice(2)
assert.ok(
  options.every((option) => ['--matrix', '--host', '--services'].includes(option)),
  'Expected --matrix, --host or --services',
)
const metadata = JSON.parse(
  execFileSync('cargo', ['metadata', '--locked', '--format-version=1', '--no-deps'], {
    cwd: desktop,
    encoding: 'utf8',
  }),
)
const app = resolve(
  metadata.target_directory,
  'release',
  process.platform === 'win32' ? 'kettu-desktop.exe' : 'kettu-desktop',
)
const captureRoot = resolve(root, 'out', 'gpui-visual')
mkdirSync(captureRoot, { recursive: true })
const output = mkdtempSync(resolve(captureRoot, 'run-'))
console.log('Recording frames in', output)

const cases = [
  ['zh-light', '--empty --zh --light --size 1282x823'],
  ['en-dark', '--en --dark --size 1280x820'],
  ['welcome', '--welcome --zh --light --size 1282x823'],
]
const matrix = [
  ['narrow-dark', '--empty --en --dark --size 640x600'],
  ['narrow-light', '--empty --zh --light --size 640x600 --reduce-motion'],
  ['history', '--history --zh --dark --size 1470x825'],
  ['permissions', '--permissions --en --light --size 1440x900'],
  ['welcome-dark', '--welcome --en --dark --size 640x600'],
  ['host-narrow', '--test-host --en --light --size 640x800'],
]
const host = ['host', '--test-host --zh --dark --size 1282x823']
const services = [
  ['services-zh-light', '--empty --zh --light --size 1282x823'],
  ['services-en-dark', '--empty --en --dark --size 1280x820'],
  ['services-zh-narrow', '--empty --zh --dark --size 640x600'],
  ['services-en-narrow', '--empty --en --light --size 640x600'],
]
const runs = options.includes('--host')
  ? [host]
  : options.includes('--services')
    ? services
    : [...cases, ...(options.includes('--matrix') ? [...matrix, ...services] : []), host]
let parseWorkflow
for (const [name, flags] of runs) {
  const dir = resolve(output, name)
  console.log(name, flags)
  const isolated = name.startsWith('services-')
  execFileSync(
    app,
    [...flags.split(' '), isolated ? '--capture-services' : '--capture-suite', dir],
    {
      cwd: root,
      timeout: 240_000,
      stdio: 'inherit',
    },
  )
  const files = readdirSync(dir)
  function requireFrames(...stems) {
    for (const stem of stems) {
      assert.ok(files.includes(`${stem}.png`), `${name} did not capture ${stem}.png`)
    }
  }
  requireFrames('initial')
  if (isolated) {
    requireFrames(
      'marketplace',
      'marketplace-detail',
      'bots',
      'bot-chat',
      'bot-edit',
      'welcome-local',
      'preferences',
      'shortcuts',
      'account',
      'developer',
      'usage-settings',
      'about',
      'usage',
      'usage-picker',
      'plan-popover',
      'tools',
      'tree',
      'editor',
      'changes',
      'shell',
      'draft-models',
      'filtered-models',
      'search',
      'options',
      'side',
      'requests',
      'questions',
      'answers',
    )
  } else if (flags.includes('--test-host')) {
    const metrics = JSON.parse(readFileSync(resolve(dir, 'metrics.json'), 'utf8'))
    assert.ok(metrics.stream.receivedBytes > 0 && metrics.historyPages > 0)
    assert.ok(metrics.stream.keys > 0)
    assert.equal(metrics.stream.typedKeyToPaint.samples, metrics.stream.keys)
    assert.equal(metrics.stream.completeBytes, 120 * 1024)
    assert.equal(metrics.splitTools, 32)
    requireFrames(
      name === 'host-narrow' ? 'approval-stack' : 'approval-split',
      'stream',
      'stream-start',
      'stream-complete',
      'history-head',
      'tools-unfolded',
      'working-diff',
      'turn-review',
      'sidechat',
      'side-answer',
      'side-quote',
      'side-restored',
      'context-detail',
      'context-items',
      'requests',
      'request-records',
      'approval-queue',
    )
  } else if (flags.includes('--welcome')) {
    requireFrames('choice', 'sign-in', 'agents', 'welcome-complete')
  } else {
    requireFrames('settings', 'shortcuts', 'routines', 'local-preview', 'link-confirm')
    if (flags.includes('--empty')) {
      requireFrames('surfaces', 'panel-artifacts', 'surfaces-menu', 'panel-restored')
    } else {
      requireFrames(
        'split-focused',
        'panel-tab-list',
        'panel-tab-actions',
        'sidechat-focus',
        'edit-prompt',
      )
    }
    parseWorkflow ??= await loadParser()
    const sources = JSON.parse(readFileSync(resolve(dir, 'workflows.json'), 'utf8'))
    for (const source of sources) {
      const { workflow, problems } = parseWorkflow(source)
      assert.deepEqual(problems, [])
      assert.ok(workflow.steps.length > 0)
    }
    assert.equal(
      parseWorkflow(sources.at(-1)).workflow.steps[0].prompt,
      '回归: "本地草稿" #1\nsteps:\n- id: test',
    )
  }
  console.log(name, files.filter((file) => file.endsWith('.png')).length, 'frames')
}

// Check native YAML against the actual host parser without starting a daemon.
async function loadParser() {
  const outDir = resolve(output, 'parser')
  await build({
    configFile: false,
    root,
    logLevel: 'warn',
    resolve: { alias: { '@shared': resolve(root, 'src/shared') } },
    build: {
      ssr: true,
      emptyOutDir: false,
      outDir,
      rolldownOptions: {
        input: resolve(root, 'src/agent-host/workflow/format.ts'),
        output: { format: 'cjs', entryFileNames: 'parse.cjs' },
      },
    },
  })
  return createRequire(import.meta.url)(resolve(outDir, 'parse.cjs')).parseWorkflow
}
