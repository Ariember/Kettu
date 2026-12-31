// Run alone with `node native/desktop/preview/native-tool-catalog.test.mjs`.
// Pure build-time verification for native-tool-catalog.ts: checks authoritative schema fidelity,
// deterministic ordering, agent/role variants, guide pieces, grant policies, and zero side effects.
import assert from 'node:assert/strict'
import console from 'node:console'
import { readFileSync } from 'node:fs'
import path from 'node:path'

const WORKER_ONLY_FIELDS = new Set([
  'token',
  'url',
  'headers',
  'env',
  'command',
  'args',
  'secret',
  'bridgeCommand',
  'transport',
  'callTimeoutMs',
  'sessionId',
  'project',
  'endpoint',
  'mcpServer',
  'toolsRevision',
])

function assertSortedUnique(values, label) {
  assert.ok(Array.isArray(values), `${label} must be an array`)
  for (let i = 0; i < values.length; i++) {
    assert.equal(typeof values[i], 'string', `${label}[${i}] must be a string`)
    assert.ok(values[i].length > 0, `${label}[${i}] must be non-empty`)
    if (i > 0) {
      assert.ok(values[i - 1] < values[i], `${label} must be strictly sorted and unique`)
    }
  }
}

function assertNoGeminiCombinators(node, where) {
  assert.ok(node && typeof node === 'object' && !Array.isArray(node), `${where} must be object`)
  for (const key of ['anyOf', 'oneOf', 'allOf', 'not']) {
    assert.equal(key in node, false, `${where} must not contain ${key}`)
  }
  assert.equal(typeof node.type, 'string', `${where}.type must be scalar string`)
  if (node.type === 'array') assertNoGeminiCombinators(node.items, `${where}.items`)
  if (node.type === 'object' && node.properties && typeof node.properties === 'object') {
    for (const [k, v] of Object.entries(node.properties)) {
      assertNoGeminiCombinators(v, `${where}.properties.${k}`)
    }
  }
  if (
    node.type === 'object' &&
    node.additionalProperties &&
    typeof node.additionalProperties === 'object'
  ) {
    assertNoGeminiCombinators(node.additionalProperties, `${where}.additionalProperties`)
  }
}

export async function verifyNativeToolCatalog(mod, sources) {
  const {
    NATIVE_TOOL_CATALOG_SCHEMA_VERSION,
    buildNativeToolCatalog,
    serializeNativeToolCatalog,
    validateNativeToolCatalog,
  } = mod

  // 1. Source hygiene: no live-native-tools import and no node: runtime I/O imports.
  const sourceText = readFileSync(path.join(import.meta.dirname, 'native-tool-catalog.ts'), 'utf8')
  assert.equal(sourceText.includes('live-native-tools'), false)
  assert.equal(/from\s+['"]node:/.test(sourceText), false)

  // 2. Deterministic pure generation and JSON round-trip.
  const first = buildNativeToolCatalog()
  const second = buildNativeToolCatalog()
  const serializedFirst = serializeNativeToolCatalog()
  const serializedSecond = serializeNativeToolCatalog()
  assert.equal(first.schemaVersion, NATIVE_TOOL_CATALOG_SCHEMA_VERSION)
  assert.equal(serializedFirst, serializedSecond)
  assert.deepEqual(first, second)
  assert.deepEqual(JSON.parse(serializedFirst), first)
  assert.doesNotThrow(() => validateNativeToolCatalog(first))

  // 3. No worker-only fields at top-level or on any tool declaration.
  for (const key of Object.keys(first)) {
    assert.equal(WORKER_ONLY_FIELDS.has(key), false, `Forbidden top-level key: ${key}`)
  }
  const byName = new Map(first.tools.map((tool) => [tool.name, tool]))
  assert.equal(byName.size, first.tools.length)
  assertSortedUnique(
    first.tools.map((t) => t.name),
    'tools',
  )
  for (const tool of first.tools) {
    for (const key of Object.keys(tool)) {
      assert.equal(WORKER_ONLY_FIELDS.has(key), false, `Forbidden key ${key} on ${tool.name}`)
    }
    assert.ok(Buffer.byteLength(tool.name, 'utf8') <= 256)
    assert.equal(/[\s\p{Cc}]/u.test(tool.name), false)
    assert.ok(tool.inputSchema && typeof tool.inputSchema === 'object')
  }

  // 4. Authoritative tool schema and group coverage against actual TS declarations.
  assert.deepEqual(first.groups.ordered, [...sources.KETTU_BUILTIN_GROUPS])
  assert.equal(byName.size, sources.TOOL_GROUPS.size)
  for (const [name, group] of sources.TOOL_GROUPS) {
    assert.ok(byName.has(name), `Catalog must include TOOL_GROUPS tool ${name}`)
    assert.equal(first.groups.toolToGroup[name], group)
    assert.ok(first.groups.groupToTools[group].includes(name))
  }
  for (const group of first.groups.ordered) {
    assertSortedUnique(first.groups.groupToTools[group], `groupToTools.${group}`)
  }
  assert.deepEqual(first.groups.presets, sources.BUILTIN_MCP_PRESETS)

  const authoritativeSamples = [
    sources.PLAN_TOOLS[0],
    sources.ARTIFACT_TOOLS[0],
    sources.SESSION_TOOLS.find((t) => t.name === 'start_session'),
    sources.MEMORY_TOOLS.find((t) => t.name === 'remember'),
    sources.BOT_TOOLS.find((t) => t.name === 'handoff_to_bot'),
    sources.SSH_TOOLS[0],
    sources.COMPUTER_TOOLS[0],
  ]
  for (const expected of authoritativeSamples) {
    assert.ok(expected, 'Expected authoritative tool sample')
    const actual = byName.get(expected.name)
    assert.ok(actual, `Missing tool ${expected.name}`)
    assert.deepEqual(actual.inputSchema, JSON.parse(JSON.stringify(expected.inputSchema)))
    assert.equal(actual.description, expected.description)
  }

  // 5. Sorted allowed flags match authoritative serviceEntry and static sets.
  const [entryBase] = sources.serviceEntry(
    'http://127.0.0.1:0/mcp',
    '0'.repeat(32),
    '',
    false,
    'marker',
    false,
  )
  const [entryAll] = sources.serviceEntry(
    'http://127.0.0.1:0/mcp',
    '0'.repeat(32),
    '',
    true,
    'tool',
    true,
  )
  const sortUnique = (items) => [...new Set(items)].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
  assert.deepEqual(first.flags.autoAllowBase, sortUnique(entryBase.autoAllow))
  assert.deepEqual(first.flags.autoAllowAll, sortUnique(entryAll.autoAllow))
  assert.deepEqual(first.flags.autoModeAllow, sortUnique(entryAll.autoModeAllow))
  assert.deepEqual(first.flags.asking, sortUnique(sources.ASKING_TOOLS))
  assert.deepEqual(first.flags.infra, sortUnique(sources.INFRA_TOOLS))
  assert.deepEqual(first.flags.core, sortUnique(sources.CORE_TOOLS))
  assert.deepEqual(first.flags.stepCore, sortUnique(sources.STEP_CORE_TOOLS))
  assert.deepEqual(first.flags.tiered, sortUnique(sources.TIERED_TOOLS))
  assert.deepEqual(first.flags.externalExcluded, sortUnique(sources.EXTERNAL_EXCLUDED_TOOLS))
  assert.deepEqual(first.flags.entryMemory, sortUnique(sources.ENTRY_MEMORY_TOOLS))
  assert.ok(first.flags.alwaysLoad.includes('set_plan'))
  assert.ok(first.flags.alwaysLoad.includes('create_artifact'))
  assert.ok(first.flags.alwaysLoad.includes('remember'))
  assert.ok(first.flags.rowless.includes('set_plan'))
  assert.ok(first.flags.rowWhenFailed.includes('remember'))
  assert.equal(first.flags.rowWhenFailed.includes('set_plan'), false)
  assert.deepEqual(first.flags.botGuarded, ['send_bot_channel_message'])
  assert.equal(first.flags.autoAllowAll.includes('send_bot_channel_message'), false)

  // 6. Agent-specific Gemini schemas and role/mode overrides.
  for (const tool of first.tools) {
    const projected = first.variants.geminiInputSchemas[tool.name]
    assert.ok(projected, `Missing Gemini inputSchema for ${tool.name}`)
    assertNoGeminiCombinators(projected, `geminiInputSchemas.${tool.name}`)
    assert.equal(projected.type, 'object')
  }
  assertNoGeminiCombinators(first.variants.gatewayGeminiInputSchemas.gateway, 'gateway')
  assertNoGeminiCombinators(
    first.variants.gatewayGeminiInputSchemas.gatewayWithServers,
    'gatewayWithServers',
  )
  assertNoGeminiCombinators(first.variants.gatewayGeminiInputSchemas.find, 'find')

  // Session roles reproduce start_session schema narrowing and restriction notes.
  const userRole = first.variants.sessionRoles.user
  assert.equal(userRole.toolNames.includes('set_session_visibility'), false)
  assert.ok(userRole.overrides.start_session)
  assert.equal('retry_of' in userRole.overrides.start_session.tool.inputSchema.properties, false)
  assert.equal('detach' in userRole.overrides.start_session.tool.inputSchema.properties, true)

  const botMainRole = first.variants.sessionRoles.bot_main
  assert.equal(botMainRole.toolNames.includes('set_session_visibility'), true)
  assert.ok(botMainRole.overrides.start_session)
  assert.equal('retry_of' in botMainRole.overrides.start_session.tool.inputSchema.properties, true)
  assert.equal('detach' in botMainRole.overrides.start_session.tool.inputSchema.properties, false)

  const derivedUserRole = first.variants.sessionRoles.derived_user
  assert.ok(derivedUserRole.overrides.start_session)
  assert.deepEqual(derivedUserRole.overrides.start_session.tool.inputSchema.required, [
    'prompt',
    'detach',
  ])
  assert.ok(
    typeof derivedUserRole.restrictionNote === 'string' &&
      derivedUserRole.restrictionNote.includes('detach: true'),
  )
  assert.equal(first.variants.sessionRoles.derived_leaf.toolNames.includes('start_session'), false)
  assert.equal(
    first.variants.sessionRoles.routine_no_subsessions.toolNames.includes('start_session'),
    false,
  )

  // Bot roles gate channel reply files and worktree delivery report strictly.
  assert.equal(first.variants.botRoles.user.toolNames.includes('attach_reply_files'), false)
  assert.equal(first.variants.botRoles.bot_main.toolNames.includes('attach_reply_files'), false)
  assert.equal(
    first.variants.botRoles.bot_main_channel.toolNames.includes('attach_reply_files'),
    true,
  )
  assert.equal(first.variants.botRoles.bot_work.toolNames.includes('report_delivery'), false)
  assert.equal(
    first.variants.botRoles.bot_work_worktree.toolNames.includes('report_delivery'),
    true,
  )
  assert.deepEqual(first.variants.botRoles.automated_none.toolNames, [])

  // Memory bot-only override narrows layer enum to ["bot"] and terminal password override updates terminal_input.
  const botOnlyRemember = first.variants.memoryModes.botOnly.overrides.remember
  assert.ok(botOnlyRemember)
  assert.deepEqual(botOnlyRemember.tool.inputSchema.properties.layer.enum, ['bot'])
  const passwordTerminalInput = first.variants.terminalPasswordOverrides.terminal_input
  assert.ok(passwordTerminalInput)
  assert.notEqual(passwordTerminalInput.tool.description, byName.get('terminal_input').description)
  assert.ok(passwordTerminalInput.tool.description.includes('Types a password only when'))

  // Agent rules match authoritative constants and harness predicates.
  assert.equal(first.variants.agentRules.agyLazyMcpVersion, sources.AGY_LAZY_MCP_VERSION)
  assert.equal(first.variants.agentRules.agyBuiltinPlanVersion, sources.AGY_BUILTIN_PLAN_VERSION)
  assert.deepEqual(first.variants.agentRules.defersMcpToolsHarnesses, [
    'claude-code',
    'codex',
    'pi',
  ])
  assert.deepEqual(first.variants.agentRules.toolGatewayHarnesses, ['antigravity'])
  assert.deepEqual(first.variants.agentRules.mcpServersByNameHarnesses, ['opencode'])
  assert.deepEqual(first.variants.agentRules.folderSkillHarnesses, [
    'claude-code',
    'codex',
    'opencode',
    'pi',
  ])
  assert.deepEqual(first.variants.agentRules.geminiSchemaHarnesses, ['antigravity', 'gemini'])

  // 7. Guide pieces match authoritative guide.ts exports and default-safe gating.
  assert.deepEqual(first.guide.topics, [...sources.GUIDE_TOPICS])
  assert.deepEqual(first.guide.partTopics, ['files', 'canvas', 'runtime'])
  assert.equal(first.guide.prompts.diagramHint, sources.DIAGRAM_HINT)
  assert.equal(first.guide.prompts.planPrompt, sources.PLAN_PROMPT)
  assert.equal(first.guide.prompts.suggestPrompt, sources.SUGGEST_PROMPT)
  assert.equal(first.guide.prompts.suggestMarkerPrompt, sources.SUGGEST_MARKER_PROMPT)
  assert.equal(first.guide.prompts.replyCards.off, '')
  assert.ok(first.guide.prompts.replyCards.auto.length > 0)
  assert.equal(first.guide.instructionPresets.guidePromptNoTools, sources.DIAGRAM_HINT)
  // Dynamic-gated guide topics must be null in baseline (never unconditionally enabled).
  for (const gatedTopic of ['computer', 'marketplace', 'ssh', 'devices', 'workflows']) {
    assert.equal(first.guide.topicTexts[gatedTopic].baseline, null)
    assert.ok(first.guide.topicTexts[gatedTopic].full.length > 0)
  }
  assert.notEqual(
    first.guide.topicTexts.terminals.variants.passwordsOff,
    first.guide.topicTexts.terminals.variants.passwordsOn,
  )
  assert.notEqual(
    first.guide.topicTexts.workflows.variants.suggestOff,
    first.guide.topicTexts.workflows.variants.suggestOn,
  )
  assert.equal(first.guide.skills.length, sources.SKILL_SPECS.length)

  // 8. Grant metadata never unconditionally enables dynamic grants and documents Rust checks.
  for (const [flag, value] of Object.entries(first.grants.defaultDynamicFlags)) {
    assert.equal(value, flag === 'replyCards' ? 'off' : false)
  }
  for (const tool of first.tools) {
    const policy = first.grants.toolPolicies[tool.name]
    assert.ok(policy, `Missing grant policy for ${tool.name}`)
    assert.equal(policy.defaultEnabled, false)
    assert.equal(policy.dynamicGrant, true)
    assert.ok(policy.requiredGates.length > 0)
  }
  assert.deepEqual(first.grants.toolPolicies.report_step.runtimeProtectedIn, ['workflow_step'])
  assert.deepEqual(first.grants.toolPolicies.handoff_to_bot.runtimeProtectedIn, ['bot_session'])
  assert.deepEqual(first.grants.toolPolicies.read_kettu_guide.runtimeProtectedIn, ['always'])
  assert.equal(first.grants.toolPolicies.computer_list_apps.externalAllowed, false)
  assert.ok(first.grants.runtimeChecksRequired.length >= 8)

  // 9. Fail-closed validation rejects tampered catalogs.
  const tamperedDynamic = structuredClone(first)
  tamperedDynamic.grants.defaultDynamicFlags.computer = true
  assert.throws(() => validateNativeToolCatalog(tamperedDynamic), /default to false/)

  const tamperedPolicy = structuredClone(first)
  tamperedPolicy.grants.toolPolicies.computer_list_apps.defaultEnabled = true
  assert.throws(() => validateNativeToolCatalog(tamperedPolicy), /unconditionally enable/)

  const tamperedWorkerField = structuredClone(first)
  tamperedWorkerField.tools[0].token = 'leaked'
  assert.throws(() => validateNativeToolCatalog(tamperedWorkerField), /Worker-only field/)

  const tamperedUnsorted = structuredClone(first)
  tamperedUnsorted.flags.core = ['z_tool', 'a_tool']
  assert.throws(() => validateNativeToolCatalog(tamperedUnsorted), /sorted/)

  const tamperedGemini = structuredClone(first)
  tamperedGemini.variants.geminiInputSchemas.set_plan = {
    type: 'object',
    anyOf: [{ type: 'object' }],
  }
  assert.throws(() => validateNativeToolCatalog(tamperedGemini), /combinator anyOf/)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const resolve = { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } }
  const load = async (rel) =>
    (await runnerImport(path.resolve(import.meta.dirname, rel), { resolve, logLevel: 'silent' }))
      .module

  const [
    catalogMod,
    kettuBuiltin,
    toolGroups,
    serviceCatalog,
    artifactTools,
    planTool,
    sessionSchema,
    memoryTools,
    botTools,
    sshTools,
    computerTools,
    toolGateway,
    guideMod,
    topicsMod,
    nextMessage,
  ] = await Promise.all([
    load('./native-tool-catalog.ts'),
    load('../../../src/shared/kettu-builtin.ts'),
    load('../../../src/agent-host/artifacts/tool-groups.ts'),
    load('../../../src/agent-host/artifacts/service-catalog.ts'),
    load('../../../src/agent-host/artifacts/tools.ts'),
    load('../../../src/agent-host/plan-tool.ts'),
    load('../../../src/agent-host/session-tools/schema.ts'),
    load('../../../src/agent-host/memory/tools.ts'),
    load('../../../src/agent-host/bots/tools.ts'),
    load('../../../src/agent-host/ssh/tools.ts'),
    load('../../../src/agent-host/computer/tools.ts'),
    load('../../../src/agent-host/tool-gateway.ts'),
    load('../../../src/agent-host/guide/guide.ts'),
    load('../../../src/agent-host/guide/topics.ts'),
    load('../../../src/agent-host/next-message.ts'),
  ])

  await verifyNativeToolCatalog(catalogMod, {
    KETTU_BUILTIN_GROUPS: kettuBuiltin.KETTU_BUILTIN_GROUPS,
    BUILTIN_MCP_PRESETS: kettuBuiltin.BUILTIN_MCP_PRESETS,
    TOOL_GROUPS: toolGroups.TOOL_GROUPS,
    ASKING_TOOLS: serviceCatalog.ASKING_TOOLS,
    EXTERNAL_EXCLUDED_TOOLS: serviceCatalog.EXTERNAL_EXCLUDED_TOOLS,
    INFRA_TOOLS: serviceCatalog.INFRA_TOOLS,
    TIERED_TOOLS: serviceCatalog.TIERED_TOOLS,
    serviceEntry: serviceCatalog.serviceEntry,
    ARTIFACT_TOOLS: artifactTools.TOOLS,
    PLAN_TOOLS: planTool.PLAN_TOOLS,
    PLAN_PROMPT: planTool.PLAN_PROMPT,
    AGY_BUILTIN_PLAN_VERSION: planTool.AGY_BUILTIN_PLAN_VERSION,
    SESSION_TOOLS: sessionSchema.SESSION_TOOLS,
    MEMORY_TOOLS: memoryTools.MEMORY_TOOLS,
    ENTRY_MEMORY_TOOLS: memoryTools.ENTRY_MEMORY_TOOLS,
    BOT_TOOLS: botTools.BOT_TOOLS,
    SSH_TOOLS: sshTools.SSH_TOOLS,
    COMPUTER_TOOLS: computerTools.COMPUTER_TOOLS,
    CORE_TOOLS: toolGateway.CORE_TOOLS,
    STEP_CORE_TOOLS: toolGateway.STEP_CORE_TOOLS,
    AGY_LAZY_MCP_VERSION: toolGateway.AGY_LAZY_MCP_VERSION,
    DIAGRAM_HINT: guideMod.DIAGRAM_HINT,
    GUIDE_TOPICS: topicsMod.GUIDE_TOPICS,
    SKILL_SPECS: topicsMod.SKILL_SPECS,
    SUGGEST_PROMPT: nextMessage.SUGGEST_PROMPT,
    SUGGEST_MARKER_PROMPT: nextMessage.SUGGEST_MARKER_PROMPT,
  })
  console.log('Native tool catalog build-time extraction checks passed.')
}
