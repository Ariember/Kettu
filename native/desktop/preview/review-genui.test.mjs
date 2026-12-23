// Run alone with `node native/desktop/preview/review-genui.test.mjs`.
import assert from 'node:assert/strict'
import path from 'node:path'

export function verifyReviewGenUi(
  projectGenUiEntry,
  validateAndMergeGenUiState,
  previewGenUiDraft,
  helpers,
) {
  // 1. Single-select table allows valid row ID or empty deselect, rejects array/unknown ID.
  const singleEntry = {
    kind: 'genui',
    id: 'entry-single-tbl',
    format: 1,
    mode: 'spec',
    title: 'Pick target host',
    interaction: 'blocking',
    status: 'waiting',
    state: { selected_host: 'h1', keep: 42 },
    spec: {
      format: 1,
      body: [
        {
          type: 'table',
          id: 'hosts',
          columns: [
            { key: 'host', label: 'Host', sortable: true, mono: true },
            { key: 'cpu', label: 'CPU %', numeric: true, sortable: true },
          ],
          rows: [
            { id: 'h1', host: 'alpha.local', cpu: 12 },
            { id: 'h2', host: 'beta.local', cpu: 88 },
          ],
          selectable: 'single',
          bindSelection: 'selected_host',
        },
      ],
      footer: {
        summaryTemplate: 'Target {{selected_host}}',
        actions: [{ type: 'button', actionId: 'run', label: 'Run on {{selected_host}}' }],
      },
    },
    after: null,
  }
  const singleProj = projectGenUiEntry(singleEntry, helpers)
  assert.equal(singleProj.review.unsupported, undefined)
  assert.equal(singleProj.review.genui.canSave, true)
  assert.equal(singleProj.review.genui.tables.length, 1)
  assert.equal(singleProj.review.genui.tables[0].id, 'hosts')
  assert.equal(singleProj.review.genui.tables[0].value, 'h1')

  const okSingle = validateAndMergeGenUiState(
    singleEntry,
    singleProj.review.genui,
    { selected_host: 'h2' },
    'run',
    helpers,
  )
  assert.equal(okSingle.ok, true)
  assert.deepEqual(okSingle.mergedState, { selected_host: 'h2', keep: 42 })
  assert.equal(okSingle.label, 'Run on h2')
  assert.equal(okSingle.summary, 'Target h2')

  const okClear = validateAndMergeGenUiState(
    singleEntry,
    singleProj.review.genui,
    { selected_host: '' },
    undefined,
    helpers,
  )
  assert.equal(okClear.ok, true)
  assert.deepEqual(okClear.mergedState, { selected_host: '', keep: 42 })

  assert.deepEqual(
    validateAndMergeGenUiState(
      singleEntry,
      singleProj.review.genui,
      { selected_host: 'h999' },
      undefined,
      helpers,
    ),
    { ok: false, code: 'invalid_request' },
  )
  assert.deepEqual(
    validateAndMergeGenUiState(
      singleEntry,
      singleProj.review.genui,
      { selected_host: ['h1'] },
      undefined,
      helpers,
    ),
    { ok: false, code: 'invalid_request' },
  )

  // Tampered projectedGenUi adding an extra row ID not in real entry.spec must be rejected.
  const tamperedProj = structuredClone(singleProj.review.genui)
  tamperedProj.tables[0].rows.push({ id: 'injected', cells: { host: 'evil', cpu: 0 } })
  assert.deepEqual(
    validateAndMergeGenUiState(
      singleEntry,
      tamperedProj,
      { selected_host: 'injected' },
      undefined,
      helpers,
    ),
    { ok: false, code: 'invalid_request' },
  )

  // 2. Interactive donut/line charts: valid label, empty deselect, unknown label rejection, sensitive block.
  const chartEntry = {
    kind: 'genui',
    id: 'entry-chart-1',
    format: 1,
    mode: 'spec',
    title: 'Cost breakdown',
    interaction: 'passive',
    status: 'active',
    state: { slice: 'Compute' },
    spec: {
      format: 1,
      body: [
        {
          type: 'chart',
          chartType: 'donut',
          unit: '$',
          data: [
            { label: 'Compute', value: 120, tone: 'accent', note: 'GPU workers' },
            { label: 'Storage', value: 45, tone: 'ok' },
          ],
          bindSelected: 'slice',
        },
        {
          type: 'chart',
          chartType: 'line',
          data: [
            { label: 'W1', value: -10 },
            { label: 'W2', value: 25 },
          ],
        },
      ],
      footer: { actions: [{ type: 'button', actionId: 'inspect', label: 'Inspect' }] },
    },
    after: null,
  }
  const chartProj = projectGenUiEntry(chartEntry, helpers)
  assert.equal(chartProj.review.unsupported, undefined)
  assert.equal(chartProj.review.genui.charts.length, 2)
  assert.equal(chartProj.review.genui.charts[0].value, 'Compute')
  assert.equal(chartProj.review.genui.charts[1].bindSelected, undefined)

  const chartOk = validateAndMergeGenUiState(
    chartEntry,
    chartProj.review.genui,
    { slice: 'Storage' },
    'inspect',
    helpers,
  )
  assert.equal(chartOk.ok, true)
  assert.equal(chartOk.mergedState.slice, 'Storage')

  const chartClear = validateAndMergeGenUiState(
    chartEntry,
    chartProj.review.genui,
    { slice: '' },
    undefined,
    helpers,
  )
  assert.equal(chartClear.ok, true)
  assert.equal(chartClear.mergedState.slice, '')

  assert.deepEqual(
    validateAndMergeGenUiState(
      chartEntry,
      chartProj.review.genui,
      { slice: 'Ghost' },
      undefined,
      helpers,
    ),
    { ok: false, code: 'invalid_request' },
  )

  // Sensitive chart bindSelected key is blocked.
  const sensitiveChart = {
    ...chartEntry,
    id: 'entry-chart-secret',
    state: { secret_token: '' },
    spec: {
      format: 1,
      body: [
        {
          type: 'chart',
          chartType: 'bar',
          data: [{ label: 'A', value: 1 }],
          bindSelected: 'secret_token',
        },
      ],
      footer: { actions: [{ type: 'button', actionId: 'ok', label: 'OK' }] },
    },
  }
  const sensitiveChartProj = projectGenUiEntry(sensitiveChart, helpers)
  assert.equal(sensitiveChartProj.review.unsupported, 'incomplete_scope')
  assert.ok(sensitiveChartProj.review.genui.blockedReasons.includes('sensitive_field'))

  // 3. Duplicate binding key between field and table blocks the card.
  const dupKeyEntry = {
    kind: 'genui',
    id: 'entry-dup',
    format: 1,
    mode: 'spec',
    title: 'Duplicate key',
    interaction: 'blocking',
    status: 'waiting',
    state: { picked: '' },
    spec: {
      format: 1,
      body: [
        { type: 'text_input', bind: 'picked', label: 'Manual pick' },
        {
          type: 'table',
          columns: [{ key: 'name', label: 'Name' }],
          rows: [{ id: 'r1', name: 'One' }],
          selectable: 'single',
          bindSelection: 'picked',
        },
      ],
      footer: { actions: [{ type: 'button', actionId: 'ok', label: 'OK' }] },
    },
    after: null,
  }
  const dupProj = projectGenUiEntry(dupKeyEntry, helpers)
  assert.equal(dupProj.review.unsupported, 'incomplete_scope')
  assert.ok(dupProj.review.genui.blockedReasons.includes('duplicate_field_key'))

  // 4. Duplicate row IDs in bound table and duplicate labels in bound chart block with invalid_option.
  const dupRowEntry = {
    ...singleEntry,
    id: 'entry-dup-row',
    spec: {
      format: 1,
      body: [
        {
          type: 'table',
          columns: [{ key: 'host', label: 'Host' }],
          rows: [
            { id: 'dup', host: 'A' },
            { id: 'dup', host: 'B' },
          ],
          selectable: 'single',
          bindSelection: 'selected_host',
        },
      ],
    },
  }
  assert.ok(
    projectGenUiEntry(dupRowEntry, helpers).review.genui.blockedReasons.includes('invalid_option'),
  )

  const dupChartEntry = {
    ...chartEntry,
    id: 'entry-dup-chart',
    spec: {
      format: 1,
      body: [
        {
          type: 'chart',
          chartType: 'bar',
          data: [
            { label: 'Same', value: 1 },
            { label: 'Same', value: 2 },
          ],
          bindSelected: 'slice',
        },
      ],
    },
  }
  assert.ok(
    projectGenUiEntry(dupChartEntry, helpers).review.genui.blockedReasons.includes(
      'invalid_option',
    ),
  )

  // 5. Oversized options (>30 on checkbox_group) still block even alongside a valid table.
  const oversizedOpts = {
    ...singleEntry,
    id: 'entry-oversized-opts',
    state: { selected_host: 'h1', many: [] },
    spec: {
      format: 1,
      body: [
        ...singleEntry.spec.body,
        {
          type: 'checkbox_group',
          bind: 'many',
          label: 'Many',
          options: Array.from({ length: 31 }, (_, i) => ({ value: `v${i}`, label: `Opt ${i}` })),
        },
      ],
    },
  }
  const overProj = projectGenUiEntry(oversizedOpts, helpers)
  assert.equal(overProj.review.unsupported, 'incomplete_scope')
  assert.ok(overProj.review.genui.blockedReasons.includes('too_many_options'))

  // 6. Display-only table (no binding) has canSave: false and does not block submit.
  const displayOnlyEntry = {
    kind: 'genui',
    id: 'entry-display-tbl',
    format: 1,
    mode: 'spec',
    title: 'Benchmark summary',
    interaction: 'blocking',
    status: 'waiting',
    state: {},
    spec: {
      format: 1,
      body: [
        {
          type: 'table',
          columns: [
            { key: 'case', label: 'Case' },
            { key: 'ms', label: 'ms', numeric: true, sortable: true },
          ],
          rows: [{ id: 'r1', case: 'Cold start', ms: 120 }],
          searchable: true,
        },
      ],
      footer: { actions: [{ type: 'button', actionId: 'ack', label: 'Acknowledge' }] },
    },
    after: null,
  }
  const dispProj = projectGenUiEntry(displayOnlyEntry, helpers)
  assert.equal(dispProj.review.unsupported, undefined)
  assert.equal(dispProj.review.genui.canSave, false)
  assert.deepEqual(
    dispProj.review.actions.map((a) => a.id),
    ['submit', 'dismiss'],
  )

  // 7. Native tabs scope infoRows, fields, tables, charts, and in-tab buttons separately;
  // visibleWhen + dynamic expressions re-project cleanly on draft preview.
  const tabsEntry = {
    kind: 'genui',
    id: 'entry-tabs-dyn',
    format: 1,
    mode: 'spec',
    title: 'Rollout workbench',
    interaction: 'blocking',
    status: 'waiting',
    state: { ha: false, replicas: 2, backupRegion: 'jp-2', picked: [], hidden_secret: 'keep' },
    spec: {
      format: 1,
      subtitle: 'Total {{replicas * (ha ? 2 : 1)}} pods',
      body: [
        {
          type: 'tabs',
          id: 'main_tabs',
          defaultTab: 'targets',
          tabs: [
            {
              id: 'general',
              label: 'General',
              children: [
                {
                  type: 'metric',
                  label: 'Effective pods',
                  expr: 'replicas * (ha ? 2 : 1)',
                  suffix: ' pods',
                },
                { type: 'switch', bind: 'ha', label: 'Cross-region failover' },
                {
                  type: 'segmented',
                  bind: 'backupRegion',
                  label: 'Failover region',
                  visibleWhen: { key: 'ha', eq: true },
                  options: [
                    { value: 'jp-2', label: 'Tokyo' },
                    { value: 'hk-1', label: 'Hong Kong' },
                  ],
                },
                { type: 'button', actionId: 'apply_general', label: 'Apply general' },
              ],
            },
            {
              id: 'targets',
              label: 'Targets',
              children: [
                {
                  type: 'table',
                  columns: [{ key: 'name', label: 'Cluster' }],
                  rows: [
                    { id: 'c1', name: 'US-East' },
                    { id: 'c2', name: 'EU-West' },
                  ],
                  selectable: 'multi',
                  bindSelection: 'picked',
                },
                {
                  type: 'chart',
                  chartType: 'bar',
                  data: [{ label: 'US', value: 2 }],
                },
                { type: 'button', actionId: 'apply_targets', label: 'Apply targets' },
              ],
            },
          ],
        },
      ],
      footer: {
        summaryTemplate: 'HA={{ha}} backup={{backupRegion}} pods={{replicas * (ha ? 2 : 1)}}',
        actions: [{ type: 'button', actionId: 'submit_all', label: 'Submit all' }],
      },
    },
    after: null,
  }
  const tabsProj = projectGenUiEntry(tabsEntry, helpers)
  assert.equal(tabsProj.review.unsupported, undefined)
  assert.equal(tabsProj.review.genui.subtitle, 'Total 2 pods')
  assert.equal(tabsProj.review.genui.tabGroups.length, 1)
  assert.equal(tabsProj.review.genui.tabGroups[0].id, 'main_tabs')
  assert.equal(tabsProj.review.genui.tabGroups[0].defaultTab, 'targets')
  assert.deepEqual(
    tabsProj.review.genui.tabGroups[0].tabs.map((t) => t.id),
    ['general', 'targets'],
  )
  // Info row, field, table, chart, and in-tab buttons carry tabScope; footer button does not.
  assert.deepEqual(tabsProj.review.genui.infoRows[0].tabScope, [
    { groupId: 'main_tabs', tabId: 'general' },
  ])
  assert.equal(tabsProj.review.genui.infoRows[0].value, '2 pods')
  assert.equal(tabsProj.review.genui.fields.length, 1) // backupRegion hidden while ha=false
  assert.deepEqual(tabsProj.review.genui.fields[0].tabScope, [
    { groupId: 'main_tabs', tabId: 'general' },
  ])
  assert.deepEqual(tabsProj.review.genui.tables[0].tabScope, [
    { groupId: 'main_tabs', tabId: 'targets' },
  ])
  assert.deepEqual(tabsProj.review.genui.charts[0].tabScope, [
    { groupId: 'main_tabs', tabId: 'targets' },
  ])
  const footerBtn = tabsProj.review.genui.submitActions.find((a) => a.actionId === 'submit_all')
  const generalBtn = tabsProj.review.genui.submitActions.find((a) => a.actionId === 'apply_general')
  assert.equal(footerBtn.tabScope, undefined)
  assert.deepEqual(generalBtn.tabScope, [{ groupId: 'main_tabs', tabId: 'general' }])

  // Reject editing hidden visibleWhen field when ha remains false.
  assert.deepEqual(
    previewGenUiDraft(tabsEntry, tabsProj.review.genui, { backupRegion: 'hk-1' }, helpers),
    { ok: false, code: 'unexpected_field' },
  )

  // Preview with ha=true reveals backupRegion and recomputes dynamic metric & subtitle.
  const prevHa = previewGenUiDraft(tabsEntry, tabsProj.review.genui, { ha: true }, helpers)
  assert.equal(prevHa.ok, true)
  assert.equal(prevHa.genui.subtitle, 'Total 4 pods')
  assert.equal(prevHa.genui.infoRows[0].value, '4 pods')
  assert.deepEqual(
    prevHa.genui.fields.map((f) => f.key),
    ['ha', 'backupRegion'],
  )

  // Iterative validation allows submitting ha=true + newly revealed backupRegion='hk-1' together.
  const submitRevealed = validateAndMergeGenUiState(
    tabsEntry,
    tabsProj.review.genui,
    { ha: true, backupRegion: 'hk-1', picked: ['c2'] },
    'submit_all',
    helpers,
  )
  assert.equal(submitRevealed.ok, true)
  assert.deepEqual(submitRevealed.mergedState, {
    ha: true,
    replicas: 2,
    backupRegion: 'hk-1',
    picked: ['c2'],
    hidden_secret: 'keep',
  })
  assert.equal(submitRevealed.summary, 'HA=true backup=hk-1 pods=4')

  // Reject invalid option on newly revealed field.
  assert.deepEqual(
    validateAndMergeGenUiState(
      tabsEntry,
      tabsProj.review.genui,
      { ha: true, backupRegion: 'invalid' },
      undefined,
      helpers,
    ),
    { ok: false, code: 'invalid_request' },
  )

  // Revealing a sensitive field via visibleWhen blocks preview & save.
  const revealedSecretEntry = {
    ...tabsEntry,
    id: 'entry-revealed-secret',
    state: { unlock: false, api_token: '' },
    spec: {
      format: 1,
      body: [
        { type: 'switch', bind: 'unlock', label: 'Unlock' },
        {
          type: 'text_input',
          bind: 'api_token',
          label: 'Token',
          visibleWhen: { key: 'unlock', eq: true },
        },
      ],
    },
  }
  const revSecProj = projectGenUiEntry(revealedSecretEntry, helpers)
  assert.deepEqual(
    previewGenUiDraft(revealedSecretEntry, revSecProj.review.genui, { unlock: true }, helpers),
    { ok: false, code: 'operation_restricted' },
  )

  // 8. Tier-2 HTML cards keep fallback + dismiss schema, never leak raw HTML,
  // and bind an irreversible digest over both HTML source and state.
  const htmlSecretCanary = '<script>window.__canary_html_secret_42=true</script>'
  const htmlWaiting = {
    kind: 'genui',
    id: 'entry-html-digest',
    format: 1,
    mode: 'html',
    title: 'Canvas inspector',
    interaction: 'blocking',
    status: 'waiting',
    html: `<div>v1 ${htmlSecretCanary}</div>`,
    fallbackMarkdown: 'Fallback text for GPUI.',
    state: { zoom: 1 },
    after: null,
  }
  const htmlProj1 = projectGenUiEntry(htmlWaiting, helpers)
  const htmlProj1Json = JSON.stringify(htmlProj1)
  assert.ok(!htmlProj1Json.includes('__canary_html_secret_42'), 'raw HTML must never leak')
  assert.ok(!htmlProj1Json.includes('<script>'), 'raw HTML tags must never leak')
  assert.equal(htmlProj1.review.genui.mode, 'html')
  assert.equal(htmlProj1.review.status, 'pending')
  assert.equal(htmlProj1.review.preview, 'Fallback text for GPUI.')
  assert.equal(htmlProj1.review.unsupported, 'unsupported_kind')
  assert.deepEqual(
    htmlProj1.review.actions.map((a) => a.id),
    ['dismiss'],
  )

  // Changing only entry.html must change digest without leaking the HTML.
  const htmlProj2 = projectGenUiEntry(
    { ...htmlWaiting, html: `<div>v2 ${htmlSecretCanary}</div>` },
    helpers,
  )
  assert.notEqual(htmlProj2.review.digest, htmlProj1.review.digest)
  assert.ok(!JSON.stringify(htmlProj2).includes('__canary_html_secret_42'))

  // Changing only entry.state must also change digest.
  const htmlProj3 = projectGenUiEntry({ ...htmlWaiting, state: { zoom: 2 } }, helpers)
  assert.notEqual(htmlProj3.review.digest, htmlProj1.review.digest)

  // Active passive HTML card also exposes dismiss and html mode; settled card exposes no actions.
  const htmlActive = projectGenUiEntry(
    { ...htmlWaiting, interaction: 'passive', status: 'active' },
    helpers,
  )
  assert.equal(htmlActive.review.status, 'info')
  assert.equal(htmlActive.review.genui.mode, 'html')
  assert.equal(htmlActive.review.genui.canPromote, true)
  assert.deepEqual(
    htmlActive.review.actions.map((a) => a.id),
    ['dismiss'],
  )
  const htmlSubmitted = projectGenUiEntry({ ...htmlWaiting, status: 'submitted' }, helpers)
  assert.deepEqual(htmlSubmitted.review.actions, [])
  assert.equal(htmlSubmitted.review.genui.canPromote, true)

  // Promoted GenUI card exposes open action and hasArtifact, without leaking raw artifactId, and changes digest.
  const promotedArtId = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
  const htmlPromoted = projectGenUiEntry(
    { ...htmlWaiting, status: 'submitted', artifactId: promotedArtId },
    helpers,
  )
  assert.equal(htmlPromoted.review.genui.hasArtifact, true)
  assert.equal(htmlPromoted.review.genui.canPromote, undefined)
  assert.deepEqual(
    htmlPromoted.review.actions.map((a) => a.id),
    ['open'],
  )
  assert.notEqual(htmlPromoted.review.digest, htmlSubmitted.review.digest)
  assert.ok(!JSON.stringify(htmlPromoted).includes(promotedArtId))

  // Local Windows HTML window scope projects interactive HTML card without fallback-only warnings,
  // while keeping an identical digest to the fallback projection.
  const htmlLocalWin = projectGenUiEntry(htmlWaiting, helpers, { allowLocalHtmlWindow: true })
  assert.equal(htmlLocalWin.review.digest, htmlProj1.review.digest)
  assert.equal(htmlLocalWin.review.unsupported, undefined)
  assert.equal(htmlLocalWin.review.warning, undefined)
  assert.equal(htmlLocalWin.review.genui.blockedReasons, undefined)
  assert.equal(htmlLocalWin.review.summary, 'Waiting · HTML interactive card')
  assert.ok(!JSON.stringify(htmlLocalWin).includes('<script>'))

  // Spec submit action no longer sets secondary confirm flag.
  const specSubmitAction = dispProj.review.actions.find((a) => a.id === 'submit')
  assert.ok(specSubmitAction)
  assert.equal(specSubmitAction.confirm, undefined)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: genuiMod }, { module: entriesMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'review-genui.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'review-entries.ts'), opts),
  ])
  verifyReviewGenUi(
    genuiMod.projectGenUiEntry,
    genuiMod.validateAndMergeGenUiState,
    genuiMod.previewGenUiDraft,
    entriesMod.reviewProjectHelpers,
  )
  console.log('Review GenUI checks passed.')
}
