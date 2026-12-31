// What a Bot channel is given to send: the text, and the files with it where the channel
// declares that it sends files. Files that do not go are counted in a line under the text, so the
// chat knows something is missing.

import { t } from '../../i18n'
import type { OutboundFile, OutboundFileRef } from '../../host/outbound-files'
import type { BotChannelTransport } from './manager'
import {
  BOT_CHANNEL_EVENTS,
  type BotChannelDefinition,
  type BotChannelEvent,
  type ChannelHookReply,
} from './types'

/** The files to go with a message: those read for it, and how many more cannot go. */
export interface ChannelMessageFiles {
  ready: readonly OutboundFile[]
  unsent: number
}

interface OutgoingEvent {
  payload: { body: string }
}

type WithFiles<E extends OutgoingEvent> = E & { payload: { files?: OutboundFileRef[] } }

export class ChannelOutbox {
  private readonly getTransport: () => BotChannelTransport

  constructor(transport: BotChannelTransport | (() => BotChannelTransport)) {
    this.getTransport = typeof transport === 'function' ? transport : () => transport
  }

  private get transport(): BotChannelTransport {
    return this.getTransport()
  }

  /** Whether the channel sends the files of a message. */
  takesFiles(item: BotChannelDefinition): boolean {
    return (
      item.channel.capabilities?.outboundFiles === true && this.transport.lendFiles !== undefined
    )
  }

  /**
   * Hands a reply to the channel. One with files waits until the channel has sent it, since the
   * files are lent only that long, and fails with what the channel handler threw.
   */
  async reply<E extends OutgoingEvent>(
    item: BotChannelDefinition,
    event: E,
    files?: ChannelMessageFiles,
  ): Promise<void> {
    const { sent, ready } = this.prepare(item, event, files)
    if (ready.length === 0) {
      await this.transport.deliver(item.channelKey, BOT_CHANNEL_EVENTS.reply, sent)
      return
    }
    const reply = await this.lend(item, BOT_CHANNEL_EVENTS.reply, sent, ready)
    if (reply.errors[0] !== undefined) throw new Error(reply.errors[0])
  }

  /** Asks the channel to send a message of its own accord, with what its handlers answered. */
  async send<E extends OutgoingEvent>(
    item: BotChannelDefinition,
    event: E,
    files?: ChannelMessageFiles,
  ): Promise<ChannelHookReply> {
    const { sent, ready } = this.prepare(item, event, files)
    return ready.length === 0
      ? this.ask(item, BOT_CHANNEL_EVENTS.send, sent)
      : this.lend(item, BOT_CHANNEL_EVENTS.send, sent, ready)
  }

  /** The event as it goes, and the files that go with it. */
  private prepare<E extends OutgoingEvent>(
    item: BotChannelDefinition,
    event: E,
    files: ChannelMessageFiles | undefined,
  ): { sent: E; ready: readonly OutboundFile[] } {
    if (!files) return { sent: event, ready: [] }
    const ready = this.takesFiles(item) ? files.ready : []
    const unsent = files.unsent + files.ready.length - ready.length
    if (unsent === 0) return { sent: event, ready }
    const note = t('bot.channel.reply.filesUnsent', { count: unsent })
    const body = event.payload.body ? `${event.payload.body}\n\n${note}` : note
    return { sent: { ...event, payload: { ...event.payload, body } }, ready }
  }

  private lend<E extends OutgoingEvent>(
    item: BotChannelDefinition,
    name: BotChannelEvent,
    event: E,
    files: readonly OutboundFile[],
  ): Promise<ChannelHookReply> {
    return this.transport.lendFiles!(item.channelKey, files, (refs) => {
      const sent: WithFiles<E> = { ...event, payload: { ...event.payload, files: refs } }
      return this.ask(item, name, sent)
    })
  }

  private async ask(
    item: BotChannelDefinition,
    name: BotChannelEvent,
    payload: unknown,
  ): Promise<ChannelHookReply> {
    if (this.transport.hookReply) {
      return this.transport.hookReply(item.channelKey, name, payload)
    }
    return {
      answers: await this.transport.hook(item.channelKey, name, payload),
      errors: [],
    }
  }
}

/** What the record of a message keeps of its files: names and sizes, never what is in them. */
export interface AuditedFiles {
  /** How many were to go with it. */
  asked: number
  sent: { name: string; size: number }[]
}

export function auditedFiles(files: ChannelMessageFiles): AuditedFiles {
  return {
    asked: files.ready.length + files.unsent,
    sent: files.ready.map((file) => ({ name: file.name, size: file.bytes.byteLength })),
  }
}

export function parseAuditedFiles(raw: Record<string, unknown>): AuditedFiles {
  const list: unknown[] = Array.isArray(raw.sent) ? raw.sent : []
  const sent = list.flatMap((item) => {
    if (typeof item !== 'object' || item === null) return []
    const { name, size } = item as Record<string, unknown>
    return typeof name === 'string' && typeof size === 'number' ? [{ name, size }] : []
  })
  return { asked: typeof raw.asked === 'number' ? raw.asked : sent.length, sent }
}
