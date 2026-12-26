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
const inherited = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  /^(PATH|SYSTEMROOT|WINDIR|TEMP|TMP|TMPDIR|LANG|LC_ALL)$/i.test(name)))

async function fixture(t, answer = 'answer') {
  const cwd = await mkdtemp(join(tmpdir(), 'agentxcode context '))
  const requests = []
  const server = createServer(async (req, res) => {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : null
    requests.push({ path: req.url, body, authorization: req.headers.authorization })
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') {
      res.writeHead(404).end()
      return
    }
    res.setHeader('content-type', 'application/json')
    res.end(JSON.stringify({ choices: [{ message: { content: answer }, finish_reason: 'stop' }] }))
  })
  t.after(async () => {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
    await rm(cwd, { recursive: true, force: true })
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const env = {
    ...inherited,
    HOME: cwd,
    USERPROFILE: cwd,
    AGENTXCODE_HOME: join(cwd, '.state'),
    AGENTXCODE_BASE_URL: 'http://127.0.0.1:' + server.address().port + '/v1',
    AGENTXCODE_MODEL: 'default-model',
    NO_COLOR: '1',
  }
  async function invoke(args, expected = 0, stdin) {
    const child = spawn(process.execPath, [launcher, ...args], { cwd, env, timeout: 15000 })
    let stdout = '', stderr = ''
    child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk })
    child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk })
    const done = once(child, 'close')
    child.stdin.end(stdin)
    const [code, signal] = await done
    assert.equal(signal, null)
    assert.equal(code, expected, stderr || stdout || String(args))
    return { stdout: stdout.trim(), stderr: stderr.trim() }
  }
  return { cwd, requests, invoke }
}

function change(pairs) {
  return '```agentxcode\n' + JSON.stringify(pairs) + '\n```'
}

test('run selects the requested model and Plan sends only the requested lines', async t => {
  const f = await fixture(t)
  await writeFile(join(f.cwd, 'file'), 'private-first\nselected-2\nselected-3\nprivate-last\n')
  const result = await f.invoke(['run', '-m', 'local/coder', '--agent', 'plan', 'Explain @file#2-3'])
  assert.equal(result.stdout, 'answer')
  assert.equal(f.requests.length, 1)
  const { path, body, authorization } = f.requests[0]
  assert.equal(path, '/v1/chat/completions')
  assert.equal(authorization, undefined)
  assert.equal(body.model, 'coder')
  assert.match(body.messages[0].content, /\bplan\b/i)
  const prompt = body.messages.at(-1).content
  assert.match(prompt, /selected-2/)
  assert.match(prompt, /selected-3/)
  assert.doesNotMatch(JSON.stringify(body), /private-first|private-last/)
})

test('Build previews selected edits and new files without writing either', async t => {
  const f = await fixture(t, change([['app file', 'changed\n'], ['new.txt', 'created\n']]))
  const original = join(f.cwd, 'app file')
  const added = join(f.cwd, 'new.txt')
  await writeFile(original, 'before\n')
  const result = await f.invoke(['run', '--agent', 'build', 'Edit @"app file" and create @new.txt'])
  assert.equal(f.requests.length, 1)
  assert.match(f.requests[0].body.messages.at(-1).content, /before/)
  assert.match(result.stdout, /^-before$/m)
  assert.match(result.stdout, /^\+changed$/m)
  assert.match(result.stdout, /^\+created$/m)
  assert.equal(await readFile(original, 'utf8'), 'before\n')
  await assert.rejects(readFile(added), { code: 'ENOENT' })
})

test('Build rejects model-supplied targets outside the selected whole files', async t => {
  const f = await fixture(t, change([['other', 'unwanted\n']]))
  await writeFile(join(f.cwd, 'source'), 'safe\n')
  await writeFile(join(f.cwd, 'other'), 'untouched\n')
  const result = await f.invoke(['run', 'Edit @source'], 1)
  assert.equal(f.requests.length, 1)
  assert.doesNotMatch(JSON.stringify(f.requests), /untouched/)
  assert.doesNotMatch(result.stdout, /^\+unwanted$/m)
  assert.equal(await readFile(join(f.cwd, 'other'), 'utf8'), 'untouched\n')
})

test('invalid, private and out-of-range mentions fail before a network request', async t => {
  const f = await fixture(t)
  await writeFile(join(f.cwd, 'file'), 'one line\n')
  await writeFile(join(f.cwd, '.env'), 'fixture-private')
  await writeFile(join(f.cwd, 'credentials.json'), 'fixture-private')
  for (const ref of ['@../file', '@.env', '@credentials.json', '@file#0', '@file#1-3']) {
    const result = await f.invoke(['run', 'Explain ' + ref], 1)
    assert.doesNotMatch(result.stdout + result.stderr, /fixture-private/)
  }
  assert.equal(f.requests.length, 0)
})

test('direct file commands and /review reject private paths and credential-bearing text', async t => {
  const f = await fixture(t)
  const key = '-----BEGIN OPENSSH PRIVATE KEY-----\nfixture-private\n'
  await writeFile(join(f.cwd, 'secret.txt'), key)
  await writeFile(join(f.cwd, 'note.txt'), key)
  await writeFile(join(f.cwd, '.env'), 'fixture-private')
  await writeFile(join(f.cwd, 'credentials.json'), 'fixture-private')
  for (const args of [
    ['run', '/review secret.txt'],
    ['run', '/review .env'],
    ['run', '/review note.txt'],
    ['ask', 'credentials.json | summarize'],
    ['review', 'note.txt'],
    ['edit', 'note.txt | update'],
  ]) {
    const result = await f.invoke(args, 1)
    assert.doesNotMatch(result.stdout + result.stderr, /fixture-private|PRIVATE KEY/)
  }
  assert.equal(f.requests.length, 0)
})

test('noninteractive shell input and likely credentials never reach the model', async t => {
  const f = await fixture(t)
  const token = 'mimo-code-cli-key-' + 'x'.repeat(32)
  for (const [args, stdin] of [
    [['run', '!echo fixture-private']],
    [['run', '-'], '  !echo fixture-private\n'],
    [['run', 'Explain ' + token]],
    [['run', '-'], '/btw Check ' + token],
    [['agent', 'Use ' + token]],
  ]) {
    const result = await f.invoke(args, 1, stdin)
    assert.doesNotMatch(result.stdout + result.stderr, /fixture-private|xxxxxxxx/)
  }
  assert.equal(f.requests.length, 0)
})

test('/btw accepts a side question and treats even a structured reply as read-only', async t => {
  const reply = change([['note', 'unrequested']])
  const f = await fixture(t, reply)
  const note = join(f.cwd, 'note')
  await writeFile(note, 'detail\n')
  const result = await f.invoke(['run', '/btw Explain @note'])
  assert.equal(f.requests.length, 1)
  assert.match(f.requests[0].body.messages.at(-1).content, /detail/)
  assert.equal(result.stdout, reply)
  assert.equal(await readFile(note, 'utf8'), 'detail\n')
})

test('/init previews a local AGENTS.md and never overwrites existing instructions', async t => {
  const f = await fixture(t)
  const guide = join(f.cwd, 'AGENTS.md')
  const result = await f.invoke(['run', '/init'])
  assert.match(result.stdout, /AGENTS\.md/)
  await assert.rejects(readFile(guide), { code: 'ENOENT' })
  await writeFile(guide, 'existing guide')
  await f.invoke(['run', '/init'], 1)
  assert.equal(await readFile(guide, 'utf8'), 'existing guide')
  assert.equal(f.requests.length, 0)
})

test('MiMo has an offline catalog and direct CLI verbs stay out of slash commands', async t => {
  const f = await fixture(t)
  const catalog = await f.invoke(['models', 'mimo'])
  assert.match(catalog.stdout, /\bmimo-v[\d.]+-/)
  const { stdout } = await f.invoke(['run', '/help'])
  const names = new Set([...stdout.matchAll(/^\/([\w-]+)/gm)].map(match => match[1]))
  for (const name of ['connect', 'models', 'agents', 'sessions', 'btw', 'init']) {
    assert.ok(names.has(name), 'Missing /' + name)
  }
  for (const name of ['read', 'files', 'grep', 'ask', 'edit', 'create', 'apply', 'model', 'providers', 'setup', 'todo', 'memory']) {
    assert.ok(!names.has(name), 'Unexpected /' + name)
  }
  await writeFile(join(f.cwd, 'file'), 'local text')
  const unknown = await f.invoke(['run', '/read file'], 1)
  assert.match(unknown.stderr, /unknown command/i)
  assert.equal((await f.invoke(['read', 'file'])).stdout, 'local text')
  assert.equal(f.requests.length, 0)
})
