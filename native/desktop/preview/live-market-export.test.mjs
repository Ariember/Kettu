// Run alone with `node native/desktop/preview/live-market-export.test.mjs`.
// Verifies segmented large-file plugin export (`views.slotExport*`):
// - Preserves small-payload `views.slotExport` fast path
// - Handles >7 MiB input while keeping every wire frame well below 7 MiB (local & remote)
// - Preserves single `plugins.slotExport` upstream RPC call semantics
// - Handles long multibyte UTF-8 and multi-chunk mixed text+base64 responses
// - Verifies error recovery, abort, TTL expiry, row isolation, close(), and zero state leaks
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const PLUGIN_ID = 'p0123456789ab'
const ENTRY_ID = 'pdf-export'
const REMOTE_FRAME_CAP = 7 * 1024 * 1024
const OUTPUT_FRAME_CAP = 16 * 1024 * 1024

async function loadModules() {
  const { runnerImport } = await import('vite')
  const resolve = {
    alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') },
  }
  const [{ module: exportMod }, { module: viewsMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-market-export.ts'), {
      resolve,
      logLevel: 'silent',
    }),
    runnerImport(path.join(import.meta.dirname, 'live-market-views.ts'), {
      resolve,
      logLevel: 'silent',
    }),
  ])
  return { exportMod, viewsMod }
}

function splitUtf8Chunks(text, maxBytes) {
  const chunks = []
  let start = 0
  let bytes = 0
  for (let i = 0; i < text.length;) {
    const cp = text.codePointAt(i)
    const step = cp > 0xffff ? 2 : 1
    const cpBytes = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4
    if (bytes > 0 && bytes + cpBytes > maxBytes) {
      chunks.push(text.slice(start, i))
      start = i
      bytes = 0
    }
    bytes += cpBytes
    i += step
  }
  if (start < text.length || chunks.length === 0) {
    chunks.push(text.slice(start))
  }
  return chunks
}

async function run() {
  const { exportMod: mod, viewsMod } = await loadModules()
  const { MarketExportStore, parseSlotExportRequest, OUTPUT_CHUNK_RAW_BYTES } = mod
  const { MarketViews } = viewsMod

  const sanitizeError = (err) => ({
    code: typeof err?.code === 'string' ? err.code : 'failed',
    ...(typeof err?.detail === 'string' ? { detail: err.detail } : {}),
  })

  // 1. Small-payload fast path preserves single inline `views.slotExport`.
  {
    const rpcCalls = []
    const store = new MarketExportStore(async (params) => {
      rpcCalls.push(params)
      return {
        ok: true,
        name: 'summary.md',
        content: [{ text: '# Summary\n' }, { base64: Buffer.from('OK').toString('base64') }],
      }
    }, sanitizeError)

    const res = await store.runSlotExport(0, 'views.slotExport', {
      pluginId: PLUGIN_ID,
      entryId: ENTRY_ID,
      of: 'conversation',
      title: 'Quick Chat',
      text: 'hello world',
    })
    assert.equal(rpcCalls.length, 1)
    assert.equal(res.action, 'views.slotExport')
    assert.equal(res.ok, true)
    assert.equal(res.name, 'summary.md')
    assert.equal(res.stream, undefined)
    assert.deepEqual(res.content, [{ text: '# Summary\n' }, { base64: 'T0s=' }])
    assert.deepEqual(store.stats(), { activeUploads: 0, activeDownloads: 0 })
  }

  // 2. >7 MiB input (8 MiB multibyte UTF-8 with CJK & emoji) segmented under 7 MiB per frame,
  //    delivered to host in ONE single `plugins.slotExport` RPC call, with multi-chunk output.
  {
    const unit = '对话记录🚀测试\n"quoted\\slash"\n'
    const unitBytes = Buffer.byteLength(unit, 'utf8')
    const repeats = Math.ceil((8 * 1024 * 1024) / unitBytes)
    const bigInput = unit.repeat(repeats)
    assert.ok(Buffer.byteLength(bigInput, 'utf8') > REMOTE_FRAME_CAP)

    const chunks = splitUtf8Chunks(bigInput, 512 * 1024)
    assert.ok(chunks.length >= 16)

    const rpcCalls = []
    const bigBinaryTail = Buffer.alloc(2 * 1024 * 1024 + 12345, 0xab)
    const bigUtf8Head = '导出内容🎉'.repeat(120_000) // ~1.92 MiB UTF-8
    const expectedOutput = Buffer.concat([Buffer.from(bigUtf8Head, 'utf8'), bigBinaryTail])

    const store = new MarketExportStore(async (params) => {
      rpcCalls.push(params)
      return {
        ok: true,
        name: 'full-session.bin',
        content: [{ text: bigUtf8Head }, { base64: bigBinaryTail.toString('base64') }],
      }
    }, sanitizeError)

    const beginReq = parseSlotExportRequest('views.slotExportBegin', {
      action: 'views.slotExportBegin',
      pluginId: PLUGIN_ID,
      entryId: ENTRY_ID,
      of: 'conversation',
      title: 'Long Session',
      totalChunks: chunks.length,
    })
    const beginRes = await store.handle(3, beginReq)
    assert.equal(beginRes.ok, true)
    assert.equal(store.stats().activeUploads, 1)

    for (let i = 0; i < chunks.length; i++) {
      const wireReq = {
        action: 'views.slotExportChunk',
        uploadId: beginRes.uploadId,
        index: i,
        text: chunks[i],
      }
      // Every serialized upload frame must stay well below 7 MiB (local & remote cap).
      assert.ok(
        Buffer.byteLength(JSON.stringify(wireReq), 'utf8') < REMOTE_FRAME_CAP,
        `chunk ${i} exceeded 7 MiB frame limit`,
      )
      const parsed = parseSlotExportRequest('views.slotExportChunk', wireReq)
      const ack = await store.handle(3, parsed)
      assert.equal(ack.ok, true)
      assert.equal(ack.index, i)
    }

    const finishRes = await store.handle(
      3,
      parseSlotExportRequest('views.slotExportFinish', {
        action: 'views.slotExportFinish',
        uploadId: beginRes.uploadId,
      }),
    )
    // Exactly one upstream `plugins.slotExport` RPC call with the exact reconstructed input.
    assert.equal(rpcCalls.length, 1)
    assert.equal(rpcCalls[0].text, bigInput)
    assert.equal(rpcCalls[0].of, 'conversation')
    assert.equal(rpcCalls[0].title, 'Long Session')
    // Upload state freed immediately after finish.
    assert.equal(store.stats().activeUploads, 0)
    assert.equal(store.stats().activeDownloads, 1)

    assert.equal(finishRes.ok, true)
    assert.equal(finishRes.name, 'full-session.bin')
    assert.ok(finishRes.stream)
    assert.equal(finishRes.stream.totalBytes, expectedOutput.byteLength)
    assert.equal(
      finishRes.stream.totalChunks,
      Math.ceil(expectedOutput.byteLength / OUTPUT_CHUNK_RAW_BYTES),
    )

    const received = []
    for (let i = 0; i < finishRes.stream.totalChunks; i++) {
      const readRes = await store.handle(
        3,
        parseSlotExportRequest('views.slotExportRead', {
          action: 'views.slotExportRead',
          exportId: finishRes.stream.exportId,
          index: i,
        }),
      )
      const frameBytes = Buffer.byteLength(JSON.stringify(readRes), 'utf8')
      assert.ok(frameBytes < REMOTE_FRAME_CAP, `read chunk ${i} exceeded 7 MiB`)
      assert.ok(frameBytes < OUTPUT_FRAME_CAP, `read chunk ${i} exceeded 16 MiB`)
      assert.equal(readRes.ok, true)
      assert.equal(readRes.done, i === finishRes.stream.totalChunks - 1)
      received.push(Buffer.from(readRes.base64, 'base64'))
    }
    assert.deepEqual(Buffer.concat(received), expectedOutput)
    // Download state freed immediately after last chunk read.
    assert.deepEqual(store.stats(), { activeUploads: 0, activeDownloads: 0 })
  }

  // 3. Small input -> large output (>inline threshold) via `views.slotExport` streams cleanly.
  {
    const largeUtf8 = '长文档导出内容🌟'.repeat(50_000)
    const store = new MarketExportStore(
      async () => ({
        ok: true,
        name: 'report.txt',
        content: [{ text: largeUtf8 }],
      }),
      sanitizeError,
      { inlineOutputMaxBytes: 64 * 1024, outputChunkRawBytes: 128 * 1024 },
    )
    const res = await store.runSlotExport(1, 'views.slotExport', {
      pluginId: PLUGIN_ID,
      entryId: ENTRY_ID,
      of: 'artifact',
      type: 'document',
      title: 'Report',
      text: '# Short',
    })
    assert.equal(res.ok, true)
    assert.ok(res.stream)
    assert.ok(res.stream.totalChunks > 1)

    // Cross-row isolation: row 2 cannot read or abort row 1's exportId.
    const wrongRow = await store.handle(
      2,
      parseSlotExportRequest('views.slotExportRead', {
        action: 'views.slotExportRead',
        exportId: res.stream.exportId,
        index: 0,
      }),
    )
    assert.equal(wrongRow.ok, false)
    assert.equal(wrongRow.error.code, 'not_found')

    // Abort from owning row cleans up download state cleanly.
    const abortRes = await store.handle(
      1,
      parseSlotExportRequest('views.slotExportAbort', {
        action: 'views.slotExportAbort',
        exportId: res.stream.exportId,
      }),
    )
    assert.equal(abortRes.ok, true)
    assert.deepEqual(store.stats(), { activeUploads: 0, activeDownloads: 0 })
  }

  // 4. Error recovery & zero leaks: host throw, out-of-order chunk, incomplete upload, invalid base64,
  //    TTL expiration, and close().
  {
    let fakeNow = 1_000_000
    let failMode = 'throw'
    const store = new MarketExportStore(
      async () => {
        if (failMode === 'throw') throw new Error('host_disconnected')
        if (failMode === 'bad_base64') {
          return { ok: true, name: 'x.bin', content: [{ base64: 'not!valid!base64' }] }
        }
        return { ok: false, error: { code: 'timeout', detail: 'script timed out' } }
      },
      sanitizeError,
      {
        inlineOutputMaxBytes: 8,
        uploadTtlMs: 1000,
        downloadTtlMs: 1000,
        now: () => fakeNow,
      },
    )

    // 4a. Host RPC throws during finish -> returns safe error, zero upload leak.
    const b1 = await store.handle(
      0,
      parseSlotExportRequest('views.slotExportBegin', {
        action: 'views.slotExportBegin',
        pluginId: PLUGIN_ID,
        entryId: ENTRY_ID,
        of: 'conversation',
        title: 'Fail',
        totalChunks: 1,
      }),
    )
    await store.handle(
      0,
      parseSlotExportRequest('views.slotExportChunk', {
        action: 'views.slotExportChunk',
        uploadId: b1.uploadId,
        index: 0,
        text: 'body',
      }),
    )
    const f1 = await store.handle(
      0,
      parseSlotExportRequest('views.slotExportFinish', {
        action: 'views.slotExportFinish',
        uploadId: b1.uploadId,
      }),
    )
    assert.equal(f1.ok, false)
    assert.equal(f1.error.code, 'request_failed')
    assert.deepEqual(store.stats(), { activeUploads: 0, activeDownloads: 0 })

    // 4b. Out-of-order chunk drops upload immediately (no leak).
    const b2 = await store.handle(
      0,
      parseSlotExportRequest('views.slotExportBegin', {
        action: 'views.slotExportBegin',
        pluginId: PLUGIN_ID,
        entryId: ENTRY_ID,
        of: 'conversation',
        title: 'Order',
        totalChunks: 2,
      }),
    )
    await assert.rejects(
      store.handle(
        0,
        parseSlotExportRequest('views.slotExportChunk', {
          action: 'views.slotExportChunk',
          uploadId: b2.uploadId,
          index: 1,
          text: 'skip',
        }),
      ),
      { code: 'invalid_request' },
    )
    assert.deepEqual(store.stats(), { activeUploads: 0, activeDownloads: 0 })

    // 4c. Corrupt base64 on streaming output fails cleanly without leaking download.
    failMode = 'bad_base64'
    const badRes = await store.runSlotExport(0, 'views.slotExport', {
      pluginId: PLUGIN_ID,
      entryId: ENTRY_ID,
      of: 'conversation',
      title: 'Corrupt',
      text: 'hello',
    })
    assert.equal(badRes.ok, false)
    assert.equal(badRes.error.code, 'invalid')
    assert.deepEqual(store.stats(), { activeUploads: 0, activeDownloads: 0 })

    // 4d. TTL expiry cleans idle uploads, and close() clears all state.
    await store.handle(
      0,
      parseSlotExportRequest('views.slotExportBegin', {
        action: 'views.slotExportBegin',
        pluginId: PLUGIN_ID,
        entryId: ENTRY_ID,
        of: 'conversation',
        title: 'Idle',
        totalChunks: 2,
      }),
    )
    assert.equal(store.stats().activeUploads, 1)
    fakeNow += 2000
    assert.equal(store.stats().activeUploads, 0)

    await store.handle(
      0,
      parseSlotExportRequest('views.slotExportBegin', {
        action: 'views.slotExportBegin',
        pluginId: PLUGIN_ID,
        entryId: ENTRY_ID,
        of: 'conversation',
        title: 'Close',
        totalChunks: 2,
      }),
    )
    store.close()
    assert.deepEqual(store.stats(), { activeUploads: 0, activeDownloads: 0 })
  }

  // 5. End-to-end through MarketViews: >7 MiB chunked upload + streamed download + close() cleanup.
  {
    const rpcCalls = []
    const largeText = '会话导出测试🚀\n'.repeat(500_000) // ~10.5 MiB UTF-8
    assert.ok(Buffer.byteLength(largeText, 'utf8') > REMOTE_FRAME_CAP)
    const chunks = splitUtf8Chunks(largeText, 512 * 1024)
    const largeOut = '输出正文✨'.repeat(220_000) // ~3.5 MiB UTF-8 (>2 MiB inline cap)

    const views = new MarketViews({
      locale: () => 'zh-CN',
      project: () => null,
      session: () => null,
      sessionListed: () => false,
      emit: () => {},
      port: {
        request: async (method, params) => {
          rpcCalls.push([method, params])
          if (method === 'plugins.slotExport') {
            return { ok: true, name: 'session.md', content: [{ text: largeOut }] }
          }
          throw new Error(`unexpected method ${method}`)
        },
      },
    })

    const begin = await views.handle(0, 1, {
      action: 'views.slotExportBegin',
      pluginId: PLUGIN_ID,
      entryId: ENTRY_ID,
      of: 'conversation',
      title: 'Big Session',
      totalChunks: chunks.length,
    })
    assert.equal(begin.ok, true)
    for (let i = 0; i < chunks.length; i++) {
      const ack = await views.handle(0, 2 + i, {
        action: 'views.slotExportChunk',
        uploadId: begin.uploadId,
        index: i,
        text: chunks[i],
      })
      assert.equal(ack.ok, true)
    }
    const fin = await views.handle(0, 1000, {
      action: 'views.slotExportFinish',
      uploadId: begin.uploadId,
    })
    assert.equal(rpcCalls.length, 1)
    assert.equal(rpcCalls[0][0], 'plugins.slotExport')
    assert.equal(rpcCalls[0][1].text, largeText)
    assert.equal(fin.ok, true)
    assert.equal(fin.name, 'session.md')
    assert.ok(fin.stream)

    const parts = []
    for (let i = 0; i < fin.stream.totalChunks; i++) {
      const chunkRes = await views.handle(0, 2000 + i, {
        action: 'views.slotExportRead',
        exportId: fin.stream.exportId,
        index: i,
      })
      assert.equal(chunkRes.ok, true)
      parts.push(Buffer.from(chunkRes.base64, 'base64'))
    }
    assert.equal(Buffer.concat(parts).toString('utf8'), largeOut)
    await views.close()
  }

  console.log('live-market-export tests passed')
}

run().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
