// Settings > Agents exposes user slash commands, never arbitrary paths.
import { lstat, mkdir, realpath } from 'node:fs/promises'
import path from 'node:path'
import type { ServiceContext } from './live-services'
import { revealLocalPath } from './live-file-actions'
import { PreviewError, toSafeErrorCode } from './protocol'

const COMMAND_ITEM_NAME = /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,62}[A-Za-z0-9])?$/

export async function handleUserCommands(ctx: ServiceContext, data: Record<string, unknown>) {
  const reveal = data.action === 'agentShowCommand'
  if (Object.keys(data).some((key) => key !== 'action' && !(reveal && key === 'name')))
    throw new PreviewError('unexpected_field')
  if (
    data.name !== undefined &&
    (typeof data.name !== 'string' || !COMMAND_ITEM_NAME.test(data.name))
  )
    throw new PreviewError('invalid_request')

  try {
    const result = await ctx.port.request('market.commandsAndRoles', undefined)
    const expected = path.join(ctx.profile, 'marketplace', 'commands')
    if (
      !path.isAbsolute(ctx.profile) ||
      !Array.isArray(result.commands) ||
      typeof result.commandsDir !== 'string' ||
      path.resolve(result.commandsDir) !== expected
    )
      throw new PreviewError('operation_restricted')
    const commands = result.commands
      .filter((item) => item.origin === 'user')
      .map((item) => {
        if (
          !COMMAND_ITEM_NAME.test(item.name) ||
          typeof item.description !== 'string' ||
          typeof item.file !== 'string' ||
          path.resolve(item.file) !== path.join(expected, item.name + '.md')
        )
          throw new PreviewError('operation_restricted')
        return { name: item.name, description: item.description.slice(0, 1000) }
      })
    if (!reveal) return { commands }
    if (data.name !== undefined && !commands.some((item) => item.name === data.name))
      throw new PreviewError('not_found')
    let parent = await realpath(ctx.profile)
    for (const part of ['marketplace', 'commands']) {
      const child = path.join(parent, part)
      if (data.name === undefined) await mkdir(child, { recursive: true })
      const stat = await lstat(child)
      if (!stat.isDirectory() || stat.isSymbolicLink())
        throw new PreviewError('operation_restricted')
      parent = child
    }
    const target = data.name === undefined ? parent : path.join(parent, data.name + '.md')
    if (data.name !== undefined && !(await lstat(target)).isFile())
      throw new PreviewError('operation_restricted')
    if (!(await revealLocalPath(target, data.name === undefined)))
      throw new PreviewError('request_failed')
    return { commands }
  } catch (error: unknown) {
    throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
  }
}
