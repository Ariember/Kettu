// Isolated OpenSSH integration peer. No shell, agent, or external forwarding.
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { createConnection } from 'node:net'
import process from 'node:process'
import { setTimeout } from 'node:timers'
import ssh2 from 'ssh2'

const { Server, utils } = ssh2
const [root, target] = process.argv.slice(2)
const client = utils.parseKey(readFileSync(join(root, 'client.pub')))
const host = utils.generateKeyPairSync('ed25519')
const server = new Server({ hostKeys: [host.private] }, (connection) => {
  connection
    .on('authentication', (auth) => {
      if (
        auth.method !== 'publickey' ||
        auth.username !== 'fixture' ||
        !auth.key.data.equals(client.getPublicSSH()) ||
        (auth.signature && !client.verify(auth.blob, auth.signature))
      ) {
        return auth.reject(['publickey'])
      }
      auth.accept()
    })
    .on('ready', () => {
      connection.on('tcpip', (accept, reject, info) => {
        if (info.destIP !== '127.0.0.1' || String(info.destPort) !== target) return reject()
        const channel = accept()
        const socket = createConnection(info.destPort, info.destIP)
        socket.on('error', () => channel.destroy())
        channel.on('close', () => socket.destroy())
        socket.pipe(channel).pipe(socket)
      })
    })
    .on('error', () => connection.end())
})
server.listen(0, '127.0.0.1', () => {
  const { port } = server.address()
  writeFileSync(join(root, 'known_hosts'), `[127.0.0.1]:${port} ${host.public.trim()}\n`)
  process.stdout.write(String(port) + '\n')
})
process.stdin.resume()
process.stdin.on('end', () => server.close())
setTimeout(() => process.exit(1), 45_000).unref()
