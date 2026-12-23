import { mkdir, writeFile } from 'node:fs/promises'
import { join } from 'node:path'

export async function writePluginProbe(root, project) {
  const folder = join(root, 'desktop-probe')
  await mkdir(join(folder, 'sh.kettu'), { recursive: true })
  await writeFile(
    join(folder, 'plugin.json'),
    JSON.stringify({
      $schema: 'https://agent-plugins.org/schemas/1.0.0/plugin.schema.json',
      name: 'desktop-probe',
      version: '1.0.0',
      extensions: {
        'sh.kettu': {
          format: 1,
          script: './sh.kettu/main.js',
          api: 1,
          ...(project && { permissions: ['projects.add'] }),
          actions: [
            { id: 'probe', title: { en: 'Probe' } },
            ...(project ? [{ id: 'register', title: { en: 'Add folder' } }] : []),
          ],
          views: [{ id: 'activity', title: { en: 'Plugin activity' }, kind: 'list' }],
          slots: [
            {
              slot: 'sidebar.page',
              id: 'page',
              view: 'activity',
              title: { en: 'Plugin activity' },
            },
            { slot: 'topbar.action', id: 'shortcut', title: { en: 'Show message' } },
            { slot: 'composer.action', id: 'draft', title: { en: 'Uppercase' } },
            { slot: 'statusbar.item', id: 'counter', title: { en: 'Worker status' } },
            { slot: 'search.source', id: 'find', title: { en: 'Probe search' } },
            { slot: 'export.format', id: 'upper', title: { en: 'Uppercase text' } },
          ],
        },
      },
    }),
  )
  await writeFile(
    join(folder, 'sh.kettu/main.js'),
    `kettu.on('action.run', async ({action}) => {
  if (action==='register') {
    const result=await kettu.call('projects.add',{path:${JSON.stringify(project ?? '')}, name:'Plugin workspace'})
    return {notice:result.outcome}
  }
  return {notice:action.toUpperCase()}
})
kettu.on('view.data', () => ({ rows: [{ id: 'ready', title: 'Probe is running' }] }))
kettu.on('slot.run', ({ id, text }) => id === 'draft' ? { replace: text.toUpperCase() } : { notice: id })
kettu.on('slot.item', () => ({ text: 'Worker ready', value: '1', refreshSeconds: 60 }))
kettu.on('slot.search', ({ query }) => [{ id: 'found', title: query + ' result' }])
kettu.on('slot.export', ({ text }) => ({ name: 'probe.txt', text: text.toUpperCase() }))`,
  )
  return folder
}
