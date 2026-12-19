// Same port contract as the live client, without a profile, CLI or real permission grant.
import assert from 'node:assert/strict'

export async function verifyLivePermissions(LiveClient) {
  const hidden = 'private-test-value'
  const grant = { id: 'allow', kind: 'allow_once', name: 'Allow', preferred: true }
  const deny = { id: 'deny', kind: 'reject_once', name: 'Deny' }
  const feedback = { id: 'revise', kind: 'reject_once', name: 'Keep planning', note: true }
  const question = {
    header: 'Target',
    question: 'Choose one',
    multiSelect: false,
    allowsText: true,
    secret: false,
    options: [{ label: 'Local', description: 'On this device', extra: hidden }, { label: 'Other' }],
    extra: hidden,
  }
  const ask = {
    requestId: 'ask',
    options: [grant, deny],
    questions: [
      question,
      { ...question, multiSelect: true, question: 'Choose several' },
      { ...question, secret: true, options: [], question: 'Private input' },
      { ...question, allowsText: false, question: 'Choice only' },
    ],
  }
  const saved = ['one', 'two'].map((id) => ({
    id,
    title: 'Review',
    agentId: 'codex',
    origin: 'user',
    projectPath: null,
    status: 'awaiting_permission',
    createdAt: 1,
    updatedAt: 2,
    permissionCount: 1,
    config: [],
    queue: [],
    usage: null,
  }))
  const tool = {
    id: 'tool',
    kind: 'tool',
    title: 'Ask',
    toolKind: 'other',
    status: 'pending',
    locations: [],
    content: [],
    permission: ask,
    permissionResult: null,
    rawInput: hidden,
  }
  const frames = []
  const sent = []
  let fail = false
  const port = {
    async request(method, params) {
      switch (method) {
        case 'projects.list':
        case 'agents.list':
          return []
        case 'sessions.list':
          return saved
        case 'sessions.open':
          return {
            session: saved.find((s) => s.id === params.sessionId),
            entries: [tool],
            older: null,
            seq: 1,
          }
        case 'sessions.snapshot':
          assert.equal(params.sessionId, 'two')
          return {
            session: saved[1],
            entries: [{ ...tool, permission: { ...ask, requestId: 'refreshed' } }],
            older: null,
            seq: 3,
          }
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
          return
        case 'permissions.respond':
          sent.push(params)
          if (fail) throw new Error(hidden)
          return
        default:
          throw new Error('Unexpected host method ' + method)
      }
    },
  }
  const client = new LiveClient(port, (frame) => {
    assert.equal(JSON.stringify(frame).includes(hidden), false, 'private data in a response')
    frames.push(frame)
  })
  async function invoke(data) {
    frames.length = 0
    client.processLine(JSON.stringify({ v: 1, id: 0, ...data }))
    await client.drain()
    return frames.at(-1)
  }
  const reply = ({ entry, request, binding }, payload) => ({
    op: 'choose',
    entry,
    request,
    binding,
    ...payload,
  })
  async function refuse(data, error) {
    const before = sent.length
    assert.equal((await invoke(data)).error, error)
    assert.equal(sent.length, before)
  }
  async function accept(data, expected) {
    const before = sent.length
    assert.equal(await invoke(data), undefined)
    assert.equal(sent.length, before + 1)
    assert.deepEqual(sent.at(-1), { sessionId: 'one', requestId: data.request, ...expected })
  }
  let seq = 1
  function update(permission, changes = {}) {
    frames.length = 0
    client.receive({
      type: 'session.patches',
      batch: {
        sessionId: 'one',
        seq: ++seq,
        patches: [{ op: 'entry.update', id: tool.id, changes: { permission, ...changes } }],
      },
    })
    return frames.at(-1).messages[0]
  }

  try {
    await client.start()
    const [card] = (await invoke({ op: 'open', session: 'one', epoch: 1 })).messages
    const [other] = (await invoke({ op: 'open', session: 'two', id: 1, epoch: 1 })).messages
    assert.notEqual(card.binding, other.binding)
    assert.equal(card.questions.length, 4)
    assert.equal(card.questions[2].secret, true)
    assert.deepEqual(card.options, [])
    assert.equal(sent.length, 0)
    const answers = [
      { question: 0, choices: [1] },
      { question: 1, choices: [0, 1], text: '补充' },
      { question: 2, choices: [], text: hidden },
    ]
    const send = reply(card, { answers })
    await refuse({ ...send, id: 1 }, 'permission_request_mismatch')
    // A non-urgent batch can reveal a gap only when the response is dispatched.
    // Wait for the new snapshot before attempting to answer the old request.
    client.receive({
      type: 'session.patches',
      batch: {
        sessionId: 'two',
        seq: 3,
        patches: [{ op: 'entry.update', id: tool.id, changes: { title: 'New request' } }],
      },
    })
    await refuse(reply(other, { id: 1, answers }), 'permission_request_mismatch')
    assert.equal(frames.at(-1).entry, undefined)
    await refuse({ ...send, binding: undefined }, 'permission_request_mismatch')
    await refuse({ ...send, request: 'old' }, 'permission_request_mismatch')
    await refuse({ ...send, entry: hidden }, 'permission_not_pending')
    await refuse({ ...send, option: 'allow' }, 'unexpected_field')
    await refuse({ ...send, note: hidden }, 'unexpected_field')
    await refuse({ ...send, values: { a: hidden } }, 'unexpected_field')
    await refuse(reply(card, { option: 'allow' }), 'invalid_permission_answers')
    for (const bad of [
      null,
      [answers[0], answers[0]],
      [{ ...answers[0], raw: hidden }],
      [{ question: 0, choices: [] }],
      [{ question: 0, choices: [0, 1] }],
      [{ question: 0, choices: [1], text: 'two' }],
      [{ question: 0, choices: [2] }],
      [{ question: 1, choices: [0, 0] }],
      [{ question: 1, choices: [0.5] }],
      [{ question: 2, choices: [], text: '😀'.repeat(5001) }],
      [{ question: 2, choices: [], text: '\ud800' }],
      [{ question: 3, choices: [], text: 'no' }],
      [{ question: 4, choices: [1] }],
    ])
      await refuse({ ...send, answers: bad }, 'invalid_permission_answers')
    await accept(send, { answers })
    await refuse(send, 'permission_already_answered')
    const result = update(null, {
      permissionResult: {
        kind: 'allow_once',
        optionId: 'answers',
        questions: [{ question: 'Private', answered: true, answer: hidden }],
      },
    })
    assert.equal(result.answered, 1)
    await refuse(send, 'permission_not_pending')
    const newer = update({ ...ask, requestId: 'new' }, { permissionResult: null })
    const changed = update({
      ...ask,
      requestId: 'new',
      questions: [{ ...question, options: [...question.options].reverse() }],
    })
    await refuse(reply(newer, { answers: [] }), 'permission_request_mismatch')
    await accept(reply(changed, { answers: [] }), { answers: [] })

    const once = { requestId: 'same-id', options: [grant, deny] }
    const original = update(once, { rawInput: 'echo first', question: undefined })
    const replaced = update(once, { rawInput: 'echo second' })
    assert.equal(original.quickActions, true)
    assert.notEqual(original.binding, replaced.binding)
    await refuse(reply(original, { option: 'allow' }), 'permission_request_mismatch')
    await accept(reply(replaced, { option: 'deny' }), { optionId: 'deny' })

    const named = update(
      { requestId: 'named', options: [grant, deny] },
      { question: 'Which option?' },
    )
    assert.ok(named.binding)
    assert.equal(named.quickActions, undefined)
    await accept(reply(named, { option: 'deny' }), { optionId: 'deny' })
    const plan = update(
      {
        requestId: 'plan',
        options: [grant, feedback],
        plan: { markdown: 'Proposed change', previous: hidden },
      },
      { question: undefined, rawInput: null },
    )
    assert.equal(plan.detail, 'Proposed change')
    await refuse(reply(plan, { option: 'allow', note: hidden }), 'invalid_permission_note')
    await refuse(reply(plan, { option: 'absent' }), 'permission_option_missing')
    for (const note of [null, '', '  ', 7, '\ud800', '😀'.repeat(2001)])
      await refuse(reply(plan, { option: 'revise', note }), 'invalid_permission_note')
    const revise = reply(plan, { option: 'revise', note: '  ' + hidden + '  ' })
    fail = true
    const failed = await invoke(revise)
    assert.equal(failed.error, 'permission_failed')
    assert.equal(failed.entry, 'tool')
    fail = false
    await accept(revise, { optionId: 'revise', note: hidden })
    const approve = update({ requestId: 'approve', options: [{ ...grant, note: true }] })
    await accept(reply(approve, { option: 'allow', note: '同意' }), {
      optionId: 'allow',
      note: '同意',
    })
    const optional = update({ requestId: 'optional', options: [feedback] })
    await accept(reply(optional, { option: 'revise' }), { optionId: 'revise' })
    const duplicate = update({ requestId: 'dup', options: [grant, { ...deny, id: grant.id }] })
    assert.equal(duplicate.unsupported, true)
    await refuse(reply(duplicate, { option: grant.id }), 'permission_unsupported')

    const field = { title: 'Label', required: true, default: hidden }
    const choices = [
      { value: hidden, label: 'First' },
      { value: 'second', label: 'Second' },
    ]
    const form = {
      kind: 'form',
      server: 'Example',
      message: 'Fill in the details',
      fields: [
        { ...field, key: 'label', type: 'text', minLength: 2 },
        { ...field, key: 'count', type: 'number', integer: true, minimum: 2 },
        { ...field, key: 'active', type: 'boolean' },
        { ...field, key: 'type', type: 'choice', choices },
        { ...field, key: 'tags', type: 'choices', choices, minItems: 1 },
        { ...field, key: 'optional', type: 'text', required: false },
      ],
    }
    const offer = { requestId: 'form', options: [grant, deny], elicitation: form }
    const formCard = update(offer, { elicitation: { kind: 'form', server: form.server } })
    assert.equal(formCard.form, form.server)
    assert.equal(formCard.questions.length, 6)
    const fields = [
      { question: 0, choices: [], text: 'Hello' },
      { question: 1, choices: [], text: '4' },
      { question: 2, choices: [1] },
      { question: 3, choices: [0] },
      { question: 4, choices: [0, 1] },
    ]
    const submit = reply(formCard, { option: grant.id, fields })
    // The public labels stay unchanged while a choice's host value changes.
    const remapped = update({
      ...offer,
      elicitation: {
        ...form,
        fields: form.fields.map((f) =>
          f.key === 'type'
            ? { ...f, choices: [{ ...choices[0], value: 'changed' }, choices[1]] }
            : f,
        ),
      },
    })
    assert.deepEqual(remapped.questions, formCard.questions)
    assert.notEqual(remapped.binding, formCard.binding)
    await refuse(submit, 'permission_request_mismatch')
    assert.equal(update(offer).binding, formCard.binding)
    await refuse({ ...submit, fields: undefined }, 'invalid_permission_form')
    await refuse({ ...submit, option: deny.id }, 'invalid_permission_form')
    await refuse({ ...submit, fields: fields.slice(1) }, 'invalid_permission_form')
    for (const text of ['x', '1', '2.5', '0x11', '1e400'])
      await refuse(
        { ...submit, fields: fields.map((f) => (f.question === 1 ? { ...f, text } : f)) },
        'invalid_permission_form',
      )
    await accept(submit, {
      values: { label: 'Hello', count: 4, active: false, type: hidden, tags: [hidden, 'second'] },
    })
    const submitted = update(null, {
      permissionResult: {
        kind: 'allow_once',
        optionId: grant.id,
        fields: [{ title: 'Label', value: hidden }],
      },
    })
    assert.equal(submitted.submitted, true)
    const empty = update(
      { ...offer, requestId: 'empty', elicitation: { ...form, fields: [] } },
      { permissionResult: null },
    )
    assert.deepEqual(empty.questions, [])
    await refuse(reply(empty, { option: grant.id }), 'invalid_permission_form')
    await accept(reply(empty, { option: grant.id, fields: [] }), { values: {} })
    const decline = update({ ...offer, requestId: 'decline' })
    await accept(reply(decline, { option: deny.id }), { optionId: deny.id })
    const url = update(
      { ...offer, requestId: 'url', elicitation: { ...form, kind: 'url', url: hidden } },
      { elicitation: { kind: 'url', server: form.server, url: hidden } },
    )
    assert.equal(url.unsupported, true)
    await refuse(reply(url, { option: grant.id }), 'permission_unsupported')
    const revoked = update(null, { permissionResult: 'withdrawn' })
    assert.equal(revoked.result, 'withdrawn')

    // Valid URL authorization without a local browser launcher stays fail-closed for allow
    // while still allowing an explicit decline.
    const noHostAuth = update(
      {
        requestId: 'url-no-host',
        options: [grant, deny],
        elicitation: {
          kind: 'url',
          server: 'Linear',
          message: 'Authorize in browser',
          url: `https://auth.example.com:8443/oauth/authorize?state=${hidden}#frag=${hidden}`,
        },
      },
      {
        permissionResult: null,
        elicitation: {
          kind: 'url',
          server: 'Linear',
          url: `https://auth.example.com:8443/oauth/authorize?state=${hidden}#frag=${hidden}`,
        },
      },
    )
    assert.equal(noHostAuth.unsupported, undefined)
    assert.equal(noHostAuth.quickActions, undefined)
    assert.equal(noHostAuth.form, undefined)
    assert.equal(noHostAuth.questions, undefined)
    assert.deepEqual(noHostAuth.authorization, {
      server: 'Linear',
      origin: 'https://auth.example.com:8443',
      canOpen: false,
    })
    assert.deepEqual(
      noHostAuth.options.map((o) => o.kind),
      ['reject_once'],
    )
    await refuse(reply(noHostAuth, { option: grant.id }), 'permission_option_missing')
    await accept(reply(noHostAuth, { option: deny.id }), { optionId: deny.id })
  } finally {
    await client.close()
  }

  await verifyUrlAuthorizationFlow(LiveClient)
}

async function verifyUrlAuthorizationFlow(LiveClient) {
  const hidden = 'oauth-secret-canary'
  const grant = { id: 'allow', kind: 'allow_once', name: 'Open browser', preferred: true }
  const deny = { id: 'deny', kind: 'reject_once', name: 'Decline' }
  const always = { id: 'always', kind: 'allow_always', name: 'Always allow' }
  const noted = { id: 'noted', kind: 'reject_once', name: 'With note', note: true }
  const session = {
    id: 'auth-session',
    title: 'Authorize',
    agentId: 'codex',
    origin: 'user',
    projectPath: null,
    status: 'awaiting_permission',
    createdAt: 1,
    updatedAt: 2,
    permissionCount: 1,
    config: [],
    queue: [],
    usage: null,
  }
  const initialUrl = `https://auth.example.com:8443/oauth/init?code=${hidden}#frag`
  const baseTool = {
    id: 'auth-tool',
    kind: 'tool',
    title: 'Connect MCP',
    toolKind: 'other',
    status: 'pending',
    locations: [],
    content: [],
    permission: {
      requestId: 'auth-init',
      options: [grant, deny],
      elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: initialUrl },
    },
    elicitation: { kind: 'url', server: 'Linear', url: initialUrl },
    permissionResult: null,
    rawInput: hidden,
  }
  function reply({ entry, request, binding }, payload) {
    return {
      op: 'choose',
      entry,
      request,
      binding,
      ...payload,
    }
  }

  // 1. Local live client with mocked runtime.marketCalls.openBrowser (never launches a real browser).
  {
    const frames = []
    const sent = []
    const opened = []
    const events = []
    let respondHandler = null
    let openHandler = null
    const port = {
      async request(method, params) {
        switch (method) {
          case 'projects.list':
          case 'agents.list':
            return []
          case 'sessions.list':
            return [session]
          case 'sessions.open':
            return { session, entries: [baseTool], older: null, seq: 1 }
          case 'sessions.watch':
          case 'sessions.unwatch':
          case 'sessions.show':
            return
          case 'permissions.respond':
            sent.push(params)
            events.push('respond:' + params.requestId)
            if (respondHandler) return await respondHandler(params)
            return
          default:
            throw new Error('Unexpected host method ' + method)
        }
      },
    }
    const runtime = {
      marketCalls: {
        bindAccount() {},
        async openBrowser(url) {
          opened.push(url)
          events.push('open:' + url)
          if (openHandler) return await openHandler(url)
          return true
        },
      },
    }
    const client = new LiveClient(
      port,
      (frame) => {
        const wire = JSON.stringify(frame)
        assert.equal(wire.includes(hidden), false, 'sensitive OAuth canary leaked to wire')
        assert.equal(wire.includes('/oauth/'), false, 'raw authorization path leaked to wire')
        assert.equal(wire.includes('code='), false, 'raw authorization query leaked to wire')
        assert.equal(wire.includes('#frag'), false, 'raw authorization fragment leaked to wire')
        frames.push(frame)
      },
      runtime,
    )
    let seq = 1
    function update(permission, changes = {}) {
      frames.length = 0
      client.receive({
        type: 'session.patches',
        batch: {
          sessionId: session.id,
          seq: ++seq,
          patches: [{ op: 'entry.update', id: baseTool.id, changes: { permission, ...changes } }],
        },
      })
      return frames.at(-1).messages[0]
    }
    async function invoke(data) {
      frames.length = 0
      client.processLine(JSON.stringify({ v: 1, id: 0, ...data }))
      await client.drain()
      return frames.at(-1)
    }
    async function refuse(data, error) {
      const beforeSent = sent.length
      const beforeOpen = opened.length
      assert.equal((await invoke(data)).error, error)
      assert.equal(sent.length, beforeSent)
      assert.equal(opened.length, beforeOpen)
    }

    try {
      await client.start()
      const openedThread = await invoke({ op: 'open', session: session.id, epoch: 1 })
      assert.equal(openedThread.op, 'thread')

      // 1a. Same-origin, same-requestId URL swap must change binding and reject stale allow.
      const urlA = `https://auth.example.com:8443/oauth/start?code=${hidden}#frag`
      const urlB = `https://auth.example.com:8443/oauth/swapped?code=${hidden}#frag`
      const cardA = update(
        {
          requestId: 'auth-1',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlA }, permissionResult: null },
      )
      assert.deepEqual(cardA.authorization, {
        server: 'Linear',
        origin: 'https://auth.example.com:8443',
        canOpen: true,
      })
      assert.equal(cardA.quickActions, undefined)
      assert.equal(cardA.form, undefined)
      assert.equal(cardA.questions, undefined)
      assert.equal(cardA.unsupported, undefined)
      assert.deepEqual(
        cardA.options.map((o) => o.kind),
        ['allow_once', 'reject_once'],
      )

      const cardB = update(
        {
          requestId: 'auth-1',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlB },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlB } },
      )
      assert.deepEqual(cardB.authorization, cardA.authorization)
      assert.notEqual(cardB.binding, cardA.binding)
      await refuse(reply(cardA, { option: grant.id }), 'permission_request_mismatch')
      await refuse(reply(cardB, { option: grant.id, fields: [] }), 'invalid_permission_form')
      await refuse(reply(cardB, { option: grant.id, note: 'ok' }), 'invalid_permission_note')
      await refuse(reply(cardB, { answers: [] }), 'permission_option_missing')
      await refuse(
        { ...reply(cardB, { option: grant.id }), binding: undefined },
        'permission_request_mismatch',
      )

      // 1b. Host rejection must NOT open browser and must unlock retry.
      respondHandler = async () => {
        throw new Error(`host failure ${hidden}`)
      }
      const hostFailed = await invoke(reply(cardB, { option: grant.id }))
      assert.equal(hostFailed.error, 'permission_failed')
      assert.equal(opened.length, 0)
      respondHandler = null

      // 1c. Retry succeeds: permissions.respond resolves BEFORE openBrowser, exact once.
      events.length = 0
      assert.equal(await invoke(reply(cardB, { option: grant.id })), undefined)
      assert.deepEqual(events, ['respond:auth-1', 'open:' + urlB])
      assert.deepEqual(sent.at(-1), {
        sessionId: session.id,
        requestId: 'auth-1',
        optionId: grant.id,
      })
      // Duplicate click before settling patch must NOT respond or open again.
      await refuse(reply(cardB, { option: grant.id }), 'permission_already_answered')
      update(null, { permissionResult: { kind: 'allow_once', optionId: grant.id } })
      await refuse(reply(cardB, { option: grant.id }), 'permission_not_pending')

      // 1d. Decline must NEVER open browser.
      const rejectCard = update(
        {
          requestId: 'auth-reject',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlA }, permissionResult: null },
      )
      const opensBeforeReject = opened.length
      assert.equal(await invoke(reply(rejectCard, { option: deny.id })), undefined)
      assert.equal(opened.length, opensBeforeReject)

      // 1e. Browser launcher returning false after host confirm must keep reply lock and surface permission_browser_failed.
      const failFalseCard = update(
        {
          requestId: 'auth-browser-false',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlA }, permissionResult: null },
      )
      openHandler = async () => false
      const falseFailure = await invoke(reply(failFalseCard, { option: grant.id }))
      assert.equal(falseFailure.op, 'failure')
      assert.equal(falseFailure.action, 'choose')
      assert.equal(falseFailure.error, 'permission_browser_failed')
      await refuse(reply(failFalseCard, { option: grant.id }), 'permission_already_answered')

      // 1f. Browser launcher throwing sensitive error after host confirm must keep lock and emit safe permission_browser_failed.
      const failThrowCard = update(
        {
          requestId: 'auth-browser-throw',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlA }, permissionResult: null },
      )
      openHandler = async () => {
        throw new Error(`spawn failed for ${urlA}`)
      }
      const throwFailure = await invoke(reply(failThrowCard, { option: grant.id }))
      assert.equal(throwFailure.op, 'failure')
      assert.equal(throwFailure.action, 'choose')
      assert.equal(throwFailure.error, 'permission_browser_failed')
      await refuse(reply(failThrowCard, { option: grant.id }), 'permission_already_answered')

      // 1g. Settling patch during permissions.respond + launcher failure still surfaces permission_browser_failed.
      const settleRaceCard = update(
        {
          requestId: 'auth-settle-race',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlA }, permissionResult: null },
      )
      respondHandler = async () => {
        client.receive({
          type: 'session.patches',
          batch: {
            sessionId: session.id,
            seq: ++seq,
            patches: [
              {
                op: 'entry.update',
                id: baseTool.id,
                changes: {
                  permission: null,
                  permissionResult: { kind: 'allow_once', optionId: grant.id },
                },
              },
            ],
          },
        })
      }
      openHandler = async () => false
      const raceFailure = await invoke(reply(settleRaceCard, { option: grant.id }))
      assert.equal(raceFailure.op, 'failure')
      assert.equal(raceFailure.action, 'choose')
      assert.equal(raceFailure.error, 'permission_browser_failed')
      await refuse(reply(settleRaceCard, { option: grant.id }), 'permission_not_pending')
      respondHandler = null
      openHandler = null

      // 1h. Loopback HTTP is allowed locally; non-loopback HTTP / javascript / userinfo fail closed with decline only.
      const loopbackUrl = `http://127.0.0.1:8787/oauth/callback?code=${hidden}`
      const loopbackCard = update(
        {
          requestId: 'auth-loopback',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Local MCP', message: 'Authorize', url: loopbackUrl },
        },
        {
          elicitation: { kind: 'url', server: 'Local MCP', url: loopbackUrl },
          permissionResult: null,
        },
      )
      assert.deepEqual(loopbackCard.authorization, {
        server: 'Local MCP',
        origin: 'http://127.0.0.1:8787',
        canOpen: true,
      })
      assert.equal(await invoke(reply(loopbackCard, { option: grant.id })), undefined)
      assert.equal(opened.at(-1), loopbackUrl)

      for (const [reqId, badUrl] of [
        ['bad-http', `http://auth.example.com/oauth/start?code=${hidden}`],
        ['bad-js', 'javascript:alert(1)'],
        ['bad-userinfo', `https://user:${hidden}@auth.example.com/oauth/start`],
      ]) {
        const badCard = update(
          {
            requestId: reqId,
            options: [grant, deny],
            elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: badUrl },
          },
          { elicitation: { kind: 'url', server: 'Linear', url: badUrl }, permissionResult: null },
        )
        assert.equal(badCard.unsupported, undefined)
        assert.deepEqual(badCard.authorization, {
          server: 'Linear',
          origin: null,
          canOpen: false,
        })
        assert.deepEqual(
          badCard.options.map((o) => o.kind),
          ['reject_once'],
        )
        await refuse(reply(badCard, { option: grant.id }), 'permission_option_missing')
        const opensBefore = opened.length
        assert.equal(await invoke(reply(badCard, { option: deny.id })), undefined)
        assert.equal(opened.length, opensBefore)
      }

      // 1i. Malformed or mixed URL elicitations must be unsupported with zero side effects.
      for (const [reqId, perm, entryPatch] of [
        [
          'bad-no-reject',
          {
            requestId: 'bad-no-reject',
            options: [grant],
            elicitation: {
              kind: 'url',
              server: 'Linear',
              message: 'Sign in',
              url: 'http://auth.example.com/oauth/start',
            },
          },
          {
            elicitation: {
              kind: 'url',
              server: 'Linear',
              url: 'http://auth.example.com/oauth/start',
            },
          },
        ],
        [
          'bad-always',
          {
            requestId: 'bad-always',
            options: [grant, always, deny],
            elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
          },
          { elicitation: { kind: 'url', server: 'Linear', url: urlA } },
        ],
        [
          'bad-note',
          {
            requestId: 'bad-note',
            options: [grant, noted],
            elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
          },
          { elicitation: { kind: 'url', server: 'Linear', url: urlA } },
        ],
        [
          'bad-mixed',
          {
            requestId: 'bad-mixed',
            options: [grant, deny],
            elicitation: {
              kind: 'url',
              server: 'Linear',
              message: 'Sign in',
              url: urlA,
              fields: [],
            },
          },
          { elicitation: { kind: 'url', server: 'Linear', url: urlA } },
        ],
        [
          'bad-entry-server-mismatch',
          {
            requestId: 'bad-entry-server-mismatch',
            options: [grant, deny],
            elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
          },
          { elicitation: { kind: 'url', server: 'Other', url: urlA } },
        ],
      ]) {
        const bad = update(perm, { ...entryPatch, permissionResult: null })
        assert.equal(bad.unsupported, true, `${reqId} should be unsupported`)
        await refuse(reply(bad, { option: grant.id }), 'permission_unsupported')
      }
      const mismatchedUrl = update(
        {
          requestId: 'bad-entry-url-mismatch',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlB }, permissionResult: null },
      )
      await refuse(reply(mismatchedUrl, { option: grant.id }), 'permission_unsupported')

      // 1j. Session removed while permissions.respond is in flight must NOT open browser.
      const midRemoveCard = update(
        {
          requestId: 'auth-mid-remove',
          options: [grant, deny],
          elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
        },
        { elicitation: { kind: 'url', server: 'Linear', url: urlA }, permissionResult: null },
      )
      const opensBeforeMidRemove = opened.length
      respondHandler = async () => {
        client.receive({ type: 'session.removed', sessionId: session.id })
      }
      const midRemoveFailure = await invoke(reply(midRemoveCard, { option: grant.id }))
      assert.equal(midRemoveFailure.op, 'failure')
      assert.equal(midRemoveFailure.action, 'choose')
      assert.equal(midRemoveFailure.error, 'permission_browser_failed')
      assert.equal(opened.length, opensBeforeMidRemove)
      respondHandler = null
      // Any choose after session.removed fails closed with session_closed and zero RPCs.
      await refuse(reply(midRemoveCard, { option: deny.id }), 'session_closed')
    } finally {
      await client.close()
    }
  }

  // 2. Closing the client while permissions.respond is in flight must NOT open browser.
  {
    const opened = []
    let releaseRespond
    const respondStarted = new Promise((resolve) => {
      releaseRespond = resolve
    })
    let finishRespond
    const respondGate = new Promise((resolve) => {
      finishRespond = resolve
    })
    const urlA = `https://auth.example.com:8443/oauth/close?code=${hidden}`
    const closeTool = {
      ...baseTool,
      permission: {
        requestId: 'auth-close',
        options: [grant, deny],
        elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
      },
      elicitation: { kind: 'url', server: 'Linear', url: urlA },
    }
    const port = {
      async request(method) {
        switch (method) {
          case 'projects.list':
          case 'agents.list':
            return []
          case 'sessions.list':
            return [session]
          case 'sessions.open':
            return { session, entries: [closeTool], older: null, seq: 1 }
          case 'sessions.watch':
          case 'sessions.unwatch':
          case 'sessions.show':
            return
          case 'permissions.respond':
            releaseRespond()
            await respondGate
            return
          default:
            throw new Error('Unexpected host method ' + method)
        }
      },
    }
    const frames = []
    const client = new LiveClient(port, (frame) => frames.push(frame), {
      marketCalls: {
        bindAccount() {},
        async openBrowser(url) {
          opened.push(url)
          return true
        },
      },
    })
    await client.start()
    client.processLine(JSON.stringify({ v: 1, id: 0, op: 'open', session: session.id, epoch: 1 }))
    await client.drain()
    const [card] = frames.at(-1).messages
    assert.equal(card.authorization.canOpen, true)
    client.processLine(JSON.stringify({ v: 1, id: 0, ...reply(card, { option: grant.id }) }))
    await respondStarted
    const closing = client.close()
    finishRespond()
    await closing
    assert.equal(opened.length, 0)
  }

  // 3. Remote client must NEVER expose canOpen=true or touch local marketCalls, even if runtime is passed.
  {
    const frames = []
    const sent = []
    const opened = []
    const urlA = `https://auth.example.com:8443/oauth/remote?code=${hidden}`
    const remoteTool = {
      ...baseTool,
      permission: {
        requestId: 'auth-remote',
        options: [grant, deny],
        elicitation: { kind: 'url', server: 'Linear', message: 'Sign in', url: urlA },
      },
      elicitation: { kind: 'url', server: 'Linear', url: urlA },
    }
    const port = {
      async request(method, params) {
        switch (method) {
          case 'projects.list':
          case 'agents.list':
            return []
          case 'sessions.list':
            return [session]
          case 'sessions.open':
            return { session, entries: [remoteTool], older: null, seq: 1 }
          case 'sessions.watch':
          case 'sessions.unwatch':
          case 'sessions.show':
            return
          case 'permissions.respond':
            sent.push(params)
            return
          default:
            throw new Error('Unexpected host method ' + method)
        }
      },
    }
    const remoteClient = new LiveClient(
      port,
      (frame) => {
        assert.equal(JSON.stringify(frame).includes(hidden), false, 'remote canary leak')
        frames.push(frame)
      },
      {
        marketCalls: {
          bindAccount() {},
          async openBrowser(url) {
            opened.push(url)
            return true
          },
        },
      },
      'linux',
      true,
    )
    try {
      await remoteClient.start()
      remoteClient.processLine(
        JSON.stringify({ v: 1, id: 0, op: 'open', session: session.id, epoch: 1 }),
      )
      await remoteClient.drain()
      const [remoteCard] = frames.at(-1).messages
      assert.equal(remoteCard.unsupported, undefined)
      assert.deepEqual(remoteCard.authorization, {
        server: 'Linear',
        origin: 'https://auth.example.com:8443',
        canOpen: false,
      })
      assert.deepEqual(
        remoteCard.options.map((o) => o.kind),
        ['reject_once'],
      )
      frames.length = 0
      remoteClient.processLine(
        JSON.stringify({ v: 1, id: 0, ...reply(remoteCard, { option: grant.id }) }),
      )
      await remoteClient.drain()
      assert.equal(frames.at(-1).error, 'permission_option_missing')
      assert.equal(sent.length, 0)
      assert.equal(opened.length, 0)

      frames.length = 0
      remoteClient.processLine(
        JSON.stringify({ v: 1, id: 0, ...reply(remoteCard, { option: deny.id }) }),
      )
      await remoteClient.drain()
      assert.equal(frames.length, 0)
      assert.deepEqual(sent, [
        { sessionId: session.id, requestId: 'auth-remote', optionId: deny.id },
      ])
      assert.equal(opened.length, 0)
    } finally {
      await remoteClient.close()
    }
  }
}

if (import.meta.main) {
  const path = await import('node:path')
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-client.ts'), {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLivePermissions(module.LiveClient)
  console.log('Live permission checks passed.')
}
