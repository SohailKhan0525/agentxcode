import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const launcher = fileURLToPath(new URL('../bin/agentxcode.mjs', import.meta.url))
const inherited = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^AGENTXCODE_/i.test(name)))

async function fixture(t, respond = () => 'ok') {
  const cwd = await mkdtemp(join(tmpdir(), 'agentxcode test '))
  const requests = []
  const server = createServer(async (req, res) => {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : null
    requests.push({ method: req.method, path: req.url, body })
    if (req.method === 'GET' && req.url === '/v1/models') {
      res.end(JSON.stringify({ data: [{ id: 'coder' }, { id: 'a-embedding' }] }))
      return
    }
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') {
      res.writeHead(404).end()
      return
    }
    const content = respond(body, res)
    if (typeof content === 'string') {
      res.end(JSON.stringify({ choices: [{ message: { content }, finish_reason: 'stop' }] }))
    }
  })
  t.after(async () => {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
    await rm(cwd, { recursive: true, force: true })
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')

  function start(args, { stdin, auto = false } = {}) {
    const env = {
      ...inherited,
      AGENTXCODE_HOME: join(cwd, '.state'),
      AGENTXCODE_BASE_URL: 'http://127.0.0.1:' + server.address().port + '/v1',
      NO_COLOR: '1',
    }
    if (!auto) env.AGENTXCODE_MODEL = 'selected'
    const child = spawn(process.execPath, [launcher, ...args], { cwd, env, timeout: 15000 })
    let stdout = '', stderr = ''
    child.stdout.setEncoding('utf8').on('data', text => { stdout += text })
    child.stderr.setEncoding('utf8').on('data', text => { stderr += text })
    const done = once(child, 'close').then(([code, signal]) => ({ code, signal, stdout, stderr }))
    child.stdin.end(stdin)
    return { child, done }
  }
  async function run(args, options) {
    const result = await start(args, options).done
    assert.equal(result.code, 0, result.stderr || result.signal || String(args))
    return result.stdout.trim()
  }
  return { cwd, requests, start, run }
}

test('models lists available IDs and automatic selection skips embeddings', async t => {
  const f = await fixture(t)
  assert.deepEqual((await f.run(['models'])).split(/\r?\n/), ['a-embedding', 'coder'])
  assert.equal(await f.run(['run', '-'], { auto: true, stdin: 'first line\nsecond line\n' }), 'ok')
  assert.deepEqual(f.requests.map(r => r.path), ['/v1/models', '/v1/models', '/v1/chat/completions'])
  const { model, messages, stream } = f.requests.at(-1).body
  assert.equal(model, 'coder')
  assert.equal(stream, true)
  assert.equal(messages.at(-1).content, 'first line\nsecond line')
})

test('explicit model streams Unicode and neutralizes terminal control characters', async t => {
  const f = await fixture(t, (_, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    for (const content of ['hello ', '🌙', '\u001b[2J\u0007\u009b\u202e']) {
      const event = JSON.stringify({ choices: [{ delta: { content } }] })
      res.write('data: ' + event + '\r\n\r\n')
    }
    res.end('data: [DONE]\n\n')
  })
  const answer = await f.run(['run', 'hello'])
  assert.match(answer, /^hello 🌙/)
  assert.doesNotMatch(answer, /[\u001b\u0007\u009b\u202e]/)
  assert.equal(f.requests.length, 1)
  assert.equal(f.requests[0].body.model, 'selected')
})

test('local commands make no request and /ask includes only the selected file', async t => {
  const f = await fixture(t)
  await writeFile(join(f.cwd, 'note file'), 'specific context')
  await writeFile(join(f.cwd, 'other'), 'unrelated content')
  assert.equal(await f.run(['run', '/read note file']), 'specific context')
  assert.match(await f.run(['run', '/grep specific']), /note file:1/)
  assert.equal(f.requests.length, 0)
  await f.run(['run', '/ask note file | explain this'])
  assert.equal(f.requests.length, 1)
  const { messages } = f.requests[0].body
  assert.match(messages.at(-1).content, /explain this/)
  assert.match(messages.at(-1).content, /specific context/)
  assert.doesNotMatch(JSON.stringify(messages), /unrelated content/)
})

test('agent reads a file only after requesting it and uses the result to answer', async t => {
  const f = await fixture(t, ({ messages }) => {
    const hasContext = JSON.stringify(messages).includes('project fact')
    return JSON.stringify(hasContext ? { tool: 'answer', arg: 'found it' } : { tool: 'read', arg: 'note' })
  })
  await writeFile(join(f.cwd, 'note'), 'project fact')
  assert.match(await f.run(['run', '/agent inspect note']), /found it/)
  assert.equal(f.requests.length, 2)
  assert.doesNotMatch(JSON.stringify(f.requests[0].body), /project fact/)
  assert.match(JSON.stringify(f.requests[1].body), /project fact/)
})

test('agent rejects mutation requests and allows at most six lookups', async t => {
  let tool = 'write'
  const f = await fixture(t, () => JSON.stringify({ tool, arg: 'note' }))
  const note = join(f.cwd, 'note')
  await writeFile(note, 'original')
  for (const [action, count, message] of [['write', 1, /unsupported tool/], ['read', 7, /limit/]]) {
    tool = action
    const before = f.requests.length
    const { code, signal, stderr } = await f.start(['run', '/agent inspect note']).done
    assert.equal(signal, null)
    assert.equal(code, 1)
    assert.match(stderr, message)
    assert.equal(f.requests.length - before, count)
    assert.equal(await readFile(note, 'utf8'), 'original')
  }
})

test('one-shot edit previews a diff, never writes and cannot apply an earlier preview', async t => {
  const f = await fixture(t, () => '```txt\nnew content\n```')
  const note = join(f.cwd, 'note')
  await writeFile(note, 'old content\n')
  const preview = await f.run(['run', '/edit note | update'])
  assert.match(preview, /^-old content$/m)
  assert.match(preview, /^\+new content$/m)
  assert.equal((await f.start(['run', '/apply']).done).code, 1)
  assert.equal(await readFile(note, 'utf8'), 'old content\n')
  assert.equal(f.requests.length, 1)
})

test('partial stream cannot produce a proposed edit', async t => {
  const f = await fixture(t, (_, res) => {
    const content = '```txt\ntruncated\n```'
    res.end('data: ' + JSON.stringify({ choices: [{ delta: { content } }] }) + '\n\n')
  })
  const note = join(f.cwd, 'note')
  await writeFile(note, 'original\n')
  const result = await f.start(['run', '/edit note | change']).done
  assert.equal(result.code, 1)
  assert.doesNotMatch(result.stdout, /^\+truncated$/m)
  assert.equal(await readFile(note, 'utf8'), 'original\n')
})

test('interrupting the launcher closes the active model connection', {
  skip: process.platform === 'win32', timeout: 10000,
}, async t => {
  const started = Promise.withResolvers()
  const closed = Promise.withResolvers()
  const f = await fixture(t, (_, res) => {
    res.once('close', closed.resolve)
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.flushHeaders()
    started.resolve()
  })
  const { child, done } = f.start(['run', 'wait'])
  await Promise.race([started.promise, done.then(r => assert.fail(r.stderr || 'Early exit'))])
  child.kill('SIGINT')
  await closed.promise
  const result = await done
  assert.ok(result.signal === 'SIGINT' || result.code === 130 || result.code === 1)
})
