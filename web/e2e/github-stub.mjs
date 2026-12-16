import { createServer } from 'node:http'

const host = process.env.GITHUB_STUB_HOST ?? '127.0.0.1'
const port = Number(process.env.GITHUB_STUB_PORT ?? '18091')

function json(res, status, body) {
  const payload = JSON.stringify(body)
  res.writeHead(status, {
    'content-type': 'application/json',
    'content-length': Buffer.byteLength(payload),
  })
  res.end(payload)
}

const server = createServer((req, res) => {
  const url = new URL(req.url ?? '/', `http://${host}:${port}`)

  if (req.method === 'GET' && url.pathname === '/healthz') {
    res.writeHead(200, { 'content-type': 'text/plain' })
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
})

server.listen(port, host, () => {
  console.log(`github stub listening on http://${host}:${port}`)
})

function shutdown() {
  server.close(() => process.exit(0))
}

process.on('SIGINT', shutdown)
process.on('SIGTERM', shutdown)
