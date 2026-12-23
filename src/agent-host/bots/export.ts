// A Bot's export before it is deleted: one zip of its definition, ROLE.md, chats, memory and space,
// so what it knew is kept outside Kettu.

import type { AgentId } from '@shared/agents'
import type { Bot, BotMoveFile } from '@shared/bots'
import { safeName } from '@shared/file-name'
import { messageMarkdown } from '@shared/markdown-export'
import type { RenderedTurn } from '../carried-context'
import { t } from '../i18n'
import { writeZipBuffer, type NativeZipWriteEntryInput } from '../native-zip-write'

export interface BotExportChat {
  title: string
  createdAt: number
  turns: RenderedTurn[]
}

export interface BotExportInput {
  bot: Bot
  roleMarkdown: string
  /** The uploaded avatar image, when the Bot has one. */
  avatar: BotMoveFile | null
  chats: BotExportChat[]
  memory: BotMoveFile[]
  space: BotMoveFile[]
  agentName(agentId: AgentId): string
}

/** One chat as Markdown: every turn's message and the agent's side of it, nothing cut. */
export function chatMarkdown(chat: BotExportChat, agentName: (agentId: AgentId) => string): string {
  const title = chat.title.trim() || t('bot.export.chat')
  const lines = [`# ${title}`, '', new Date(chat.createdAt).toISOString(), '']
  for (const turn of chat.turns) {
    lines.push(`## ${t('bot.export.you')}`, '', messageMarkdown(turn.user), '')
    lines.push(
      `## ${agentName(turn.agentId)}`,
      '',
      messageMarkdown(turn.assistant) || t('bot.export.noReply'),
      '',
    )
  }
  return lines.join('\n')
}

/**
 * The Bot's definition as stored, without what only this computer's records need. It holds no
 * secret: entry credentials and webhook secrets stay in the key store.
 */
function definitionOf(bot: Bot): Partial<Bot> {
  const kept: Partial<Bot> = { ...bot }
  delete kept.mainSessionId
  delete kept.unread
  delete kept.lastWorkAt
  delete kept.idleDismissedAt
  return kept
}

/** The zip's name: the Bot's name and the day. */
export function botExportName(bot: Bot, now: number): string {
  const day = new Date(now).toISOString().slice(0, 10)
  return `${safeName(bot.name, bot.handle || 'bot')}-${day}.zip`
}

export async function botExportZip(input: BotExportInput): Promise<Uint8Array> {
  const entries: NativeZipWriteEntryInput[] = [
    { path: 'bot.json', data: `${JSON.stringify(definitionOf(input.bot), null, 2)}\n` },
    { path: 'ROLE.md', data: input.roleMarkdown },
  ]
  if (input.avatar) {
    entries.push({ path: input.avatar.path, data: Buffer.from(input.avatar.data, 'base64') })
  }
  input.chats.forEach((chat, index) => {
    // The number keeps chats of the same title apart.
    const stem = safeName(chat.title.trim() || t('bot.export.chat'), 'chat')
    entries.push({
      path: `chats/${String(index + 1).padStart(2, '0')} ${stem}.md`,
      data: chatMarkdown(chat, input.agentName),
    })
  })
  for (const file of input.memory) {
    entries.push({ path: `memory/${file.path}`, data: Buffer.from(file.data, 'base64') })
  }
  for (const file of input.space) {
    entries.push({ path: `space/${file.path}`, data: Buffer.from(file.data, 'base64') })
  }
  const zip = await writeZipBuffer(entries, { compression: 'deflate' })
  return new Uint8Array(zip.buffer, zip.byteOffset, zip.byteLength)
}
