import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { dirname } from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { publishScriptHost } from './package-html.mjs'

const desktop = dirname(import.meta.dirname)

// Cargo can put each test in a different build directory. Keep the exact executable it
// reports so the browser checks don't rebuild the desktop after asset generation.
async function desktopTestExecutable(visual) {
  const args = ['test', '--locked', '--message-format=json-render-diagnostics']
  if (visual) args.push('--no-run', '--features', 'visual-tests', '--bin', 'kettu-desktop')
  const child = spawn('cargo', args, {
    cwd: desktop,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'inherit'],
  })
  const closed = once(child, 'close')
  let executable
  let built = false
  for await (const line of createInterface({ input: child.stdout })) {
    // After build-finished Cargo forwards the test harness output verbatim.
    if (built) {
      process.stdout.write(line + '\n')
      continue
    }
    const item = JSON.parse(line)
    if (item.reason === 'build-finished') built = item.success
    if (
      item.reason === 'compiler-artifact' &&
      item.target.name === 'kettu-desktop' &&
      item.profile.test &&
      item.executable
    ) {
      executable = item.executable
    }
  }
  const [code, signal] = await closed
  if (code !== 0) throw new Error(`Desktop tests failed (${signal ?? code})`)
  if (!built || !executable) throw new Error('Could not locate the desktop test executable')
  return executable
}

export async function testDesktop(filters, helper) {
  const executable = await desktopTestExecutable(Boolean(helper))
  if (helper) await publishScriptHost(helper, dirname(executable))
  if (filters.length) {
    execFileSync(executable, filters, { cwd: desktop, stdio: 'inherit', windowsHide: true })
  }
}

if (import.meta.main) await testDesktop(process.argv.slice(2))
