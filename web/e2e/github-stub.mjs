import { writeFileSync } from 'node:fs'
import { createServer } from 'node:http'

const explicitHosts = process.env.GITHUB_STUB_HOST
const hosts = (explicitHosts ?? '127.0.0.1,::1')
  .split(',')
  .map((value) => value.trim())
  .filter(Boolean)
const port = Number(process.env.GITHUB_STUB_PORT ?? '18091')
const readyFile = process.env.GITHUB_STUB_READY_FILE

function json(res, status, body) {
  const payload = JSON.stringify(body)
  res.writeHead(status, {
    'content-type': 'application/json',
    'content-length': Buffer.byteLength(payload),
  })
  res.end(payload)
}

function handleRequest(req, res) {
  const url = new URL(req.url ?? '/', 'http://stub.local')

  if (req.method === 'GET' && url.pathname === '/healthz') {
    res.writeHead(200, {
      'content-type': 'text/plain',
      'x-stub-pid': String(process.pid),
    })
    res.end('ok')
    return
  }

  if (req.method === 'GET' && url.pathname === '/login/oauth/authorize') {
    const redirectUri = url.searchParams.get('redirect_uri')
    if (!redirectUri) {
      json(res, 400, { error: 'missing redirect_uri' })
      return
    }
    const target = new URL(redirectUri)
    target.searchParams.set('code', 'stub')
    const state = url.searchParams.get('state')
    if (state !== null) {
      target.searchParams.set('state', state)
    }
    res.writeHead(302, { location: target.toString() })
    res.end()
    return
  }

  if (req.method === 'POST' && url.pathname === '/login/oauth/access_token') {
    req.resume()
    req.on('end', () => {
      json(res, 200, {
        access_token: 'stub-access-token',
        expires_in: 28800,
        refresh_token: 'stub-refresh-token',
        refresh_token_expires_in: 15897600,
        token_type: 'bearer',
      })
    })
    return
  }

  if (req.method === 'GET' && url.pathname === '/user') {
    json(res, 200, { login: 'stub-owner', id: 1 })
    return
  }

  if (req.method === 'GET' && /^\/user\/memberships\/orgs\/[^/]+$/.test(url.pathname)) {
    json(res, 200, { state: 'active', role: 'admin' })
    return
  }

  json(res, 404, { message: 'not found' })
}

function formatHost(host) {
  return host.includes(':') ? `[${host}]` : host
}

const servers = []

async function start() {
  const listening = []
  for (const host of hosts) {
    const server = createServer(handleRequest)
    await new Promise((resolve, reject) => {
      const onError = (err) => {
        if (!explicitHosts && host === '::1' && (err.code === 'EAFNOSUPPORT' || err.code === 'EADDRNOTAVAIL')) {
          console.warn(`github stub skipping ${host}:${port} (${err.code})`)
          resolve()
          return
        }
        reject(err)
      }
      server.once('error', onError)
      server.listen(port, host, () => {
        server.off('error', onError)
        servers.push(server)
        listening.push(`http://${formatHost(host)}:${port}`)
        resolve()
      })
    })
  }

  if (servers.length === 0) {
    throw new Error('github stub failed to bind any listener')
  }

  console.log(`github stub listening on ${listening.join(', ')}`)
  if (readyFile) {
    writeFileSync(readyFile, `${process.pid}\n`)
  }
}

start().catch((err) => {
  console.error(`github stub failed to start: ${err.message}`)
  process.exit(1)
})

function shutdown() {
  if (servers.length === 0) {
    process.exit(0)
  }
  let remaining = servers.length
  for (const server of servers) {
    server.closeAllConnections?.()
    server.close(() => {
      remaining -= 1
      if (remaining === 0) process.exit(0)
    })
  }
}

process.on('SIGINT', shutdown)
process.on('SIGTERM', shutdown)
