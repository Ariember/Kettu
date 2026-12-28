import { execFile } from 'node:child_process'
import { readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { promisify } from 'node:util'
import { expect, it } from 'vitest'
import { tempFolder } from '../testing/temp'

// The standalone check loads the host outside Vitest, without Vitest's native kernel defines.
it('rechecks tooling failures through the native installer and negotiated ACP session', async () => {
  const dir = await tempFolder('kettu harness ')
  const previous = path.join(dir, 'previous.json')
  const out = path.join(dir, 'result.json')
  const failure = { harness: 'autohand', status: 'fail', failures: 2, step: 'install' }
  const broken = { ...failure, version: '0.2.3', log: "Cannot find module 'adapter'" }
  const missingKernel = "Cannot find module '/checkout/src/agent-host/kettu-host.node'"
  const results = [
    { ...failure, version: '0.2.4', log: missingKernel },
    broken,
    { ...failure, version: '0.2.2', log: missingKernel },
    {
      ...failure,
      version: '0.2.1',
      step: 'session',
      log: [
        'initialize: {"protocolVersion":2,"agentCapabilities":{},"agentInfo":{"version":"0.2.1"}}',
        'session/new failed: {"code":-32602,"data":{"mcpServers":{"_errors":["Invalid input: expected array, received undefined"]}}}',
      ].join('\n'),
    },
  ]
  await writeFile(previous, JSON.stringify({ results }))

  const adapter = `
    require('node:readline').createInterface({ input: process.stdin }).on('line', line => {
      const { id, method, params } = JSON.parse(line)
      const { version } = require('./package.json')
      const legacy = version === '0.2.1'
      const info = { name: 'adapter', version }
      const result = legacy
        ? { protocolVersion: params.protocolVersion, agentInfo: info, agentCapabilities: {} }
        : { protocolVersion: 2, info, capabilities: { session: {} } }
      const valid = version !== '0.2.4' &&
        (legacy ? Array.isArray(params.mcpServers) : !('mcpServers' in params))
      const reply = method === 'initialize' ? { result } : {
        error: { code: valid ? -32000 : -32602, message: valid ? 'Sign in' : 'Invalid params' }
      }
      console.log(JSON.stringify({ jsonrpc: '2.0', id, ...reply }))
    })
  `
  const npm = `
    const fs = require('node:fs')
    const [action, spec, field] = process.argv.slice(2)
    if (action === 'view') {
      if (field === 'version' && !spec.includes('>=')) process.exit(1)
      console.log(JSON.stringify(field === 'version' ? ['0.2.1', '0.2.2', '0.2.3', '0.2.4'] : {}))
    } else if (action === 'install') {
      const [[name, version]] = Object.entries(JSON.parse(fs.readFileSync('package.json')).dependencies)
      const dir = 'node_modules/' + name
      fs.mkdirSync(dir, { recursive: true })
      fs.writeFileSync(dir + '/package.json', JSON.stringify({ version, bin: 'index.cjs' }))
      fs.writeFileSync(dir + '/index.cjs', ${JSON.stringify(adapter)})
    } else if (action === '--version') console.log('11.0.0')
    else process.exit(1)
  `
  if (process.platform === 'win32') {
    await writeFile(path.join(dir, 'npm.cjs'), npm)
    await writeFile(path.join(dir, 'npm.cmd'), `@"${process.execPath}" "%~dp0npm.cjs" %*\r\n`)
  } else {
    await writeFile(path.join(dir, 'npm'), '#!/usr/bin/env node\n' + npm, { mode: 0o755 })
  }

  const env: NodeJS.ProcessEnv = { ...process.env, PATH: dir + path.delimiter + process.env.PATH }
  delete env.GITHUB_STEP_SUMMARY
  await promisify(execFile)(
    process.execPath,
    ['tools/harness-checks/check.mjs', '--only', 'autohand', '--previous', previous, '--out', out],
    { env, windowsHide: true },
  )
  const report = JSON.parse(await readFile(out, 'utf8'))
  expect(report.results).toMatchObject([
    { version: '0.2.4', status: 'fail', step: 'session', failures: 1 },
    broken,
    { version: '0.2.2', status: 'pass', failures: 0 },
    { version: '0.2.1', status: 'pass', failures: 0 },
  ])
}, 60_000)
