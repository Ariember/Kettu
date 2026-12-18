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
  } finally {
    await client.close()
  }
}
