// The page in Chromium over the development server. Needs only Node and a
// Chromium or Chrome: set CHROME to its path.
import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir, userInfo } from 'node:os';
import { join, relative } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { all } from '../page/texts.js';

const here = import.meta.dirname;
const read = (path) => readFileSync(join(here, path), 'utf8');
const MARKER = 'synthetic-marker-7319';
const PHRASE = 'invented phrase 7319';
const NEXT = 'changed phrase 2846';
let browser;

const chrome = process.env.CHROME || ['google-chrome', 'chromium', 'chromium-browser'].find((name) => {
  try {
    return execFileSync('which', [name], { stdio: ['ignore', 'pipe', 'ignore'] });
  } catch {
    return false;
  }
});

const filesIn = (folder) => readdirSync(folder, { recursive: true, withFileTypes: true })
  .filter((entry) => entry.isFile()).map((entry) => relative(folder, join(entry.parentPath, entry.name)));

/** The commands of Chromium over its pipe: no port and no library. */
function connect(profile) {
  const process = spawn(chrome, ['--headless=new', '--no-sandbox', '--disable-gpu', '--no-first-run',
    '--disable-background-networking', `--user-data-dir=${profile}`, '--remote-debugging-pipe', 'about:blank'],
  { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
  const waiting = new Map();
  const listeners = [];
  let number = 0;
  let rest = '';
  process.stdio[4].setEncoding('utf8').on('data', (data) => {
    const messages = (rest + data).split('\0');
    rest = messages.pop();
    for (const text of messages) {
      const message = JSON.parse(text);
      if (message.id) {
        const [resolve, reject] = waiting.get(message.id);
        waiting.delete(message.id);
        if (message.error) reject(new Error(message.error.message));
        else resolve(message.result);
      } else for (const listener of listeners) listener(message);
    }
  });
  const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    waiting.set(++number, [resolve, reject]);
    process.stdio[3].write(`${JSON.stringify({ id: number, method, params, sessionId })}\0`);
  });
  return { process, send, listeners };
}

function start() {
  const profile = mkdtempSync(join(tmpdir(), 'pepper-vault-chrome-'));
  return { ...connect(profile), profile };
}

async function stop(chromium) {
  const ended = new Promise((resolve) => chromium.process.once('exit', resolve));
  await chromium.send('Browser.close').catch(() => {});
  await ended;
  rmSync(chromium.profile, { recursive: true, force: true, maxRetries: 5 });
}

/** A server with an empty folder, and the page on it. The stand-in codec is
    fast, and a test can change its file like another program. */
async function open(language = 'ru', codec = ['standin'], env = {}, chromium = browser) {
  const folder = mkdtempSync(join(tmpdir(), 'pepper-vault-page-'));
  const binary = process.env.DEV_SERVER ?? join(here, '../target/debug/pepper-vault-desktop-dev');
  const server = spawn(binary, [folder, ...codec], { stdio: ['ignore', 'pipe', 'inherit'], env: { ...process.env, ...env } });
  const address = await new Promise((resolve, reject) => {
    server.stdout.setEncoding('utf8').once('data', (text) => resolve(text.trim()));
    server.once('error', reject);
  });
  const ask = async (path, body) => (await fetch(address + path, { method: 'POST', body: JSON.stringify(body ?? null) })).json();
  await ask('/call', { op: 'language', language });
  const { targetId } = await chromium.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await chromium.send('Target.attachToTarget', { targetId, flatten: true });
  const send = (method, params) => chromium.send(method, params, sessionId);
  const page = { folder, address, ask, send, requests: [], messages: [], heap: '' };
  chromium.listeners.push((message) => {
    if (message.sessionId !== sessionId) return;
    if (message.method === 'Network.requestWillBeSent') page.requests.push(message.params.request.url);
    if (message.method === 'Runtime.consoleAPICalled' || message.method === 'Runtime.exceptionThrown'
      || message.method === 'Log.entryAdded') page.messages.push(JSON.stringify(message.params));
    if (message.method === 'HeapProfiler.addHeapSnapshotChunk') page.heap += message.params.chunk;
  });
  page.run = async (expression) => {
    const answer = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (answer.exceptionDetails) throw new Error(JSON.stringify(answer.exceptionDetails));
    return answer.result.value;
  };
  page.until = async (expression) => {
    for (let count = 0; count < 1200; count += 1) {
      if (await page.run(expression)) return;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    assert.fail(`${expression}: ${await page.run('document.body.innerText')}`);
  };
  page.press = async (selector) => {
    // A question takes no answer in its first moment, and none before its outcome is shown.
    if (selector.endsWith('-yes')) await page.until(`!document.querySelector('${selector}').matches('[data-waiting], [aria-disabled=true]')`);
    await page.run(`document.querySelector(${JSON.stringify(selector)}).click()`);
  };
  /** Real clicks at one place, each with its number in a multiple click. */
  page.click = async ({ x, y }, ...counts) => {
    for (const clickCount of counts) {
      for (const type of ['mousePressed', 'mouseReleased']) {
        await send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount });
      }
      await new Promise((resolve) => setTimeout(resolve, 75));
    }
  };
  page.type = (selector, text) => page.run(`{ const input = document.querySelector(${JSON.stringify(selector)});
    input.value = ${JSON.stringify(text)}; input.dispatchEvent(new Event('input', { bubbles: true })); }`);
  page.key = async (key, code, modifiers = 0) => {
    const params = { key, code, modifiers, windowsVirtualKeyCode: { Tab: 9, Enter: 13, Escape: 27, ArrowDown: 40 }[key] ?? 0 };
    if (key === 'Enter') params.text = '\r';
    await send('Input.dispatchKeyEvent', { type: 'keyDown', ...params });
    await send('Input.dispatchKeyEvent', { type: 'keyUp', ...params });
  };
  page.command = (name) => send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'x', commands: [name] });
  page.text = (selector) => page.run(`document.querySelector(${JSON.stringify(selector)})?.textContent ?? ''`);
  page.value = (selector) => page.run(`document.querySelector(${JSON.stringify(selector)})?.value`);
  page.at = (session) => page.until(`document.getElementById('screen').className === '${session}'
    && !document.body.classList.contains('working')`);
  page.create = async () => {
    await page.at('start');
    await page.press('#screen .actions .primary');
    await page.at('new');
    await page.type('#phrase', PHRASE);
    await page.type('#again', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    await page.until(`document.querySelector('#entries p') !== null`);
  };
  /** Open a database that another program wrote, with these fields: name, value, flag. */
  page.foreign = async (fields) => {
    await ask('/test/foreign', { phrase: PHRASE, fields });
    await page.at('start');
    await page.press('#screen .actions button:not(.primary)');
    await page.at('locked');
    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    await page.until(`document.querySelector('#entries [data-id]') !== null`);
    await page.press('#entries [data-id]');
    await page.until(`document.querySelector('#edit') !== null`);
  };
  page.reveal = async (name) => {
    await page.press(`[data-show=${name}]`);
    await page.until(`document.querySelector('[data-value=${name}][data-open]') !== null`);
    return page.text(`[data-value=${name}]`);
  };
  /** Take the version in the file as a whole: with the one answer if only that has
      changed, with the button below otherwise. */
  page.takeFile = async () => {
    const one = await page.run(`document.querySelector('#accept-yes')?.dataset.whole === '0'`);
    await page.press(one ? '#accept-yes' : '[data-whole="0"]');
  };
  page.saved = async () => {
    await page.press('#save');
    await page.until(`document.getElementById('status').textContent === 'Saved'`);
  };
  page.add = async (title) => {
    await page.press('#add');
    await page.type('#Title', title);
    await page.type('#UserName', `${MARKER}-user`);
    await page.type('#Password', `${MARKER}-password`);
    await page.type('#Notes', `${MARKER}-notes`);
    await page.press('#save');
    await page.until(`document.querySelector('#card h2')?.textContent === '${title}' && document.querySelector('#edit') !== null
      && !document.body.classList.contains('working')`);
  };
  /** Choose a file with old passwords and read it. */
  page.import = async (name, text) => {
    mkdirSync(join(folder, 'old'), { recursive: true });
    writeFileSync(join(folder, 'old', name), text);
    await ask('/test/import', name);
    await page.press('#import');
    await page.at('import');
    await page.press('#import-read');
    await page.until(`document.querySelector('#import-counts') !== null`);
  };
  page.close = async () => {
    await chromium.send('Target.closeTarget', { targetId });
    server.kill();
    rmSync(folder, { recursive: true, force: true });
  };
  await send('Emulation.setFocusEmulationEnabled', { enabled: true });
  for (const domain of ['Network', 'Runtime', 'Log', 'Page']) await send(`${domain}.enable`);
  await send('Page.navigate', { url: address });
  await page.until(`document.querySelector('#preview strong') !== null`);
  return page;
}

// Each test has its own server and page, so they run at the same time.
describe('the page', { concurrency: true }, () => {
before(() => {
  assert.ok(chrome, 'no Chromium found: set CHROME');
  browser = start();
});

after(() => stop(browser));

test('the whole path of the owner, without a request to anywhere else', async () => {
  // With the codec of the application, on a real file.
  const page = await open('ru', []);
  const other = await open('ru', []);
  mkdirSync(join(page.folder, 'old'));
  writeFileSync(join(page.folder, 'old/passwords.txt'), MIXED);
  try {
    const report = await page.run(`${read('walk.js')}\nwalk((name) => fetch('/test/event', { method: 'POST', body: JSON.stringify(name) }))`);
    assert.equal(report.failed, null, JSON.stringify(report));
    assert.equal(report.interrupted, 'Правка сохранена. База закрыта');
    assert.equal(report.purged, 'Запись удалена из текущей базы. В прежних версиях она осталась');
    assert.equal(report.chosen, 'Новая версия записана, база открыта');
    assert.match(report.imported, /^Строк в файле: 27\. Стали полями: 19, заметками: 2\./);
    assert.equal(readFileSync(join(page.folder, 'old/passwords.txt'), 'utf8'), MIXED);
    const file = readFileSync(join(page.folder, 'base/demo.kdbx'));
    assert.equal(file.subarray(0, 8).toString('hex'), '03d9a29a67fb4bb5');
    for (const text of ['demo-user', 'synthetic-first', 'second line', 'Synthetic bank', 'invented-import']) assert.ok(!file.includes(text), text);
    if (process.env.TIMES) console.log(report.milliseconds);
    // No phrase and no value is in any file: the state, the settings, the backups.
    for (const name of filesIn(page.folder)) {
      if (name === join('old', 'passwords.txt')) continue;
      const bytes = readFileSync(join(page.folder, name));
      for (const text of [PHRASE, NEXT, 'invented-import']) assert.ok(!bytes.includes(text), `${name}: ${text}`);
    }
    // On another computer the last backup is the only file, under a name of its own.
    const copies = readdirSync(join(page.folder, 'copies')).sort();
    assert.equal(copies.length, 2);
    assert.equal(report.backup, `Файл: ${copies[1]}`);
    mkdirSync(join(other.folder, 'base'), { recursive: true });
    copyFileSync(join(page.folder, 'copies', copies[1]), join(other.folder, 'base/demo.kdbx'));
    const there = await other.run(`${read('walk.js')}\nwalk(null, ${JSON.stringify(report.records)})`);
    assert.equal(there.failed, null, JSON.stringify(there));
    assert.equal(there.records.length, 4);
    assert.ok(JSON.stringify(there.records).includes('Password: invented-import-one'));
    for (const url of page.requests) assert.ok(url.startsWith(`${page.address}/`), url);
    // A refusal of the policy or an error of the script would be here.
    assert.deepEqual(page.messages, []);
    await page.run(`fetch('https://example.com/').catch(() => 0)`);
    assert.ok(page.messages.some((text) => text.includes('Content Security Policy')), 'the policy lets requests out');
  } finally {
    await other.close();
    await page.close();
  }
});

test('after locking, by hand or by idleness, the page holds no value', async () => {
  const page = await open();
  try {
    await page.create();
    await page.add('Mail');
    const values = async () => {
      page.heap = '';
      await page.send('HeapProfiler.collectGarbage');
      await page.send('HeapProfiler.takeHeapSnapshot', { reportProgress: false });
      return page.heap.includes(MARKER) || (await page.run('document.documentElement.outerHTML')).includes(MARKER);
    };
    await page.press('[data-show=Password]');
    await page.until(`document.querySelector('[data-open]') !== null`);
    assert.ok(await values(), 'this check finds a value that is there');
    await page.press('[data-copy=Password]');
    await page.until(`document.getElementById('status').textContent.includes('30')`);
    assert.equal(await page.ask('/test/clipboard'), `${MARKER}-password`);
    await page.ask('/test/later', 31);
    assert.equal(await page.ask('/test/clipboard'), null);
    await page.press('#lock');
    await page.at('locked');
    assert.equal(await values(), false, 'after the button');

    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    await page.until(`document.querySelector('#entries li button') !== null`);
    // An unsaved change is a value too.
    await page.press('#add');
    await page.type('#Password', `${MARKER}-unsaved`);
    await page.ask('/test/later', 301);
    await page.at('locked');
    assert.equal(await values(), false, 'after five minutes');

    // The system says so: the page is empty before it has asked anything.
    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    await page.until(`document.querySelector('#entries li button') !== null`);
    await page.press('#entries li button');
    await page.until(`document.querySelector('[data-copy=Password]') !== null`);
    await page.press('[data-copy=Password]');
    await page.until(`document.getElementById('status').textContent.includes('30')`);
    assert.equal(await secured(page), '');
    assert.equal(await page.ask('/test/clipboard'), null);
    await page.at('locked');
    assert.equal(await values(), false, 'after an event of the system');
    // A phrase that is not sent yet goes as well.
    await page.type('#phrase', `${MARKER}-phrase`);
    assert.equal(await page.run(`window.pepperVaultSecured(); document.getElementById('phrase').value`), '');
  } finally {
    await page.close();
  }
});

test('a change that comes right after an event is told as lost', async () => {
  const page = await open('en');
  try {
    await page.create();
    await page.add('Mail');
    await page.press('#edit');
    await page.type('#Notes', 'too late');
    await page.run(`{ const invoke = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, values) => {
        if (values.request.op === 'change') await fetch('/test/event', { method: 'POST' });
        return invoke(command, values);
      }; }`);
    await page.press('#save');
    await page.at('locked');
    await page.until(`document.querySelector('#failure p') !== null`);
    assert.match(await page.text('#failure'), /^The change was not saved\. The database is locked/);
    assert.ok(!readFileSync(join(page.folder, 'base/demo.kdbx'), 'utf8').includes('too late'));
  } finally {
    await page.close();
  }
});

/** The system locks, and what the screen shows right after the page is told. The page
    asks by itself once a second and could know it before: those questions wait here. */
async function secured(page) {
  await page.run(`{ const invoke = window.__TAURI__.core.invoke; const asked = [];
    window.asking = asked;
    window.answer = () => { window.__TAURI__.core.invoke = invoke; asked.splice(0).forEach((go) => go()); };
    window.__TAURI__.core.invoke = async (command, values) => {
      if (values.request.op === 'state') await new Promise((go) => asked.push(go));
      return invoke(command, values);
    }; }`);
  await page.until('window.asking.length > 0');
  assert.equal(await page.ask('/test/event'), true);
  const shown = await page.run(`window.pepperVaultSecured(); document.getElementById('screen').textContent`);
  await page.run('window.answer()');
  return shown;
}

/** Lets a test act while one kind of question is on its way: before the program
    has it, or while its answer comes back. Counts what the screen has shown. */
async function between(page) {
  await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.stop = {}; window.held = [];
    const wait = (when, op) => (window.stop[when] === op ? new Promise((go) => window.held.push(go)) : null);
    window.__TAURI__.core.invoke = async (command, values) => {
      await wait('before', values.request.op);
      const answer = await invoke(command, values);
      await wait('after', values.request.op);
      return answer;
    };
    window.seen = '';
    new MutationObserver(() => { window.seen += document.getElementById('screen').outerHTML; })
      .observe(document.getElementById('screen'), { childList: true, subtree: true, attributes: true }); }`);
  const status = (text) => page.until(`document.getElementById('status').textContent === '${text}'`);
  /** The event comes while the question waits. The page is told twice, as for a
      locked screen and the sleep after it. */
  const event = async (when, op, action, told = true) => {
    await page.run(`window.stop = { ${when}: '${op}' }`);
    await action();
    await page.until('window.held.length > 0');
    await page.ask('/test/event');
    if (told) {
      assert.equal(await page.run(`window.pepperVaultSecured(); window.pepperVaultSecured();
        [...document.querySelectorAll('#screen input')].map((one) => one.value).join('')`), '');
      assert.doesNotMatch(await page.run(`document.getElementById('screen').outerHTML`), new RegExp(`${MARKER}|Mail|id="found"`), op);
    }
    await page.run(`window.seen = ''; window.stop = {}; window.held.splice(0).forEach((go) => go())`);
  };
  /** It stays locked over the next questions of the page, and nothing came back. */
  const locked = async () => {
    await page.at('locked');
    await new Promise((resolve) => setTimeout(resolve, 1500));
    await page.at('locked');
    assert.doesNotMatch(await page.run('window.seen'), new RegExp(`${MARKER}|Mail|id="(found|entries|groups)"`));
  };
  const unlock = async () => {
    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
  };
  const again = async () => {
    await unlock();
    await page.at('open');
    await page.until(`document.querySelector('#entries [data-id]') !== null`);
  };
  return { event, locked, status, unlock, again };
}

test('an unlock that an event overtakes opens nothing (F-1)', async () => {
  const page = await open('en');
  try {
    const { event, locked, unlock, again } = await between(page);
    // A new database as well.
    await page.at('start');
    await page.press('#screen .actions .primary');
    await page.at('new');
    await event('before', 'create', async () => {
      await page.type('#phrase', PHRASE);
      await page.type('#again', PHRASE);
      await page.press('form [type=submit]');
    });
    await page.until(`document.querySelector('#failure p') !== null && !document.body.classList.contains('working')`);
    await page.at('new');
    assert.match(await page.text('#failure'), /Enter the phrase again/);
    assert.deepEqual(readdirSync(join(page.folder, 'base')), []);
    await page.type('#phrase', PHRASE);
    await page.type('#again', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    await page.add('Mail');
    await page.press('#lock');
    for (const told of [true, false]) {
      await page.at('locked');
      await event('before', 'unlock', unlock, told);
      await locked();
      assert.match(await page.text('#failure'), /Enter the phrase again/);
      assert.equal((await page.ask('/call', { op: 'state' })).ok.session, 'locked');
      await again();
      await page.press('#lock');
    }
  } finally {
    await page.close();
  }
});

test('an answer from before an event is not shown, and what it says of a save is told (F-2)', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.create();
    await page.add('Mail');
    const { event, locked, status, unlock, again } = await between(page);
    const form = async (text) => {
      // The card of an entry that was just saved is there already.
      await page.run(`document.querySelector('#edit') ?? document.querySelector('#entries [data-id]').click()`);
      await page.until(`document.querySelector('#edit') !== null`);
      await page.press('#edit');
      await page.type('#Notes', text);
    };
    const edit = (text) => async () => {
      await form(text);
      await page.press('#save');
    };
    const SAVED = 'The change was saved. The database is locked';
    // On the way back: the change itself, then what the page asks after it.
    for (const op of ['change', 'list', 'entry']) {
      await event('after', op, async () => {
        if (op !== 'entry') return edit(`${MARKER}-${op}`)();
        await page.run('window.stop = {}');
        await form(`${MARKER}-${op}`);
        await page.run(`window.stop = { after: 'entry' }`);
        await page.press('#save');
      });
      await locked();
      await status(SAVED);
      assert.ok(readFileSync(file, 'utf8').includes(`${MARKER}-${op}`), op);
      await again();
    }
    // The sleep after the locked screen comes while the page asks how things are.
    await event('after', 'change', edit(`${MARKER}-twice`));
    await page.run(`window.stop = { after: 'state' }`);
    await page.until('window.held.length > 0');
    await page.run(`window.pepperVaultSecured(); window.stop = {}; window.held.splice(0).forEach((go) => go())`);
    await locked();
    await status(SAVED);
    await again();
    // Overtaken by the event, it is not saved, and that is told too.
    await event('before', 'change', edit(`${MARKER}-late`));
    await locked();
    assert.match(await page.text('#failure'), /^The change was not saved\./);
    assert.ok(!readFileSync(file, 'utf8').includes(`${MARKER}-late`));
    await again();

    const history = async () => {
      await page.press('#history');
      await page.until(`document.querySelector('[data-kept]') !== null && !document.body.classList.contains('working')`);
      await page.press('[data-kept]');
    };
    await event('after', 'compare', history);
    await locked();
    await status('The database is locked');
    await again();
    await event('after', 'restore', async () => {
      await history();
      await page.until(`document.querySelector('#restore') !== null && !document.body.classList.contains('working')`);
      await page.press('#restore');
      await page.press('#restore-yes');
    });
    await locked();
    await status('The earlier version is back. The database is locked');

    // The database was open for a moment, and its answer names the groups.
    await event('after', 'unlock', unlock);
    await locked();
    await status('The database is locked');
  } finally {
    await page.close();
  }
});

test('a change by another program is shown and not written over', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  const read = (path) => readFileSync(path, 'utf8');
  try {
    await page.create();
    await page.add('Mail');
    const theirs = read(file).replace(`${MARKER}-notes`, 'from another program');
    writeFileSync(file, theirs);
    await page.press('#edit');
    await page.type('#Password', 'own value');
    await page.press('#save');
    await page.at('blocked');
    await page.until(`document.querySelector('[data-whole="0"]') !== null`);
    assert.equal(read(file), theirs);
    assert.match(await page.run(`document.getElementById('failure').textContent`), /^The change was not saved\./);
    await page.takeFile();
    await page.at('open');
    // The change is still in the form, and only the changed field is sent.
    await page.until(`document.querySelector('#Password')?.value === 'own value'`);
    await page.press('#save');
    await page.until(`document.querySelector('#card')?.textContent.includes('from another program')`);
    assert.ok(read(file).includes('own value'));
  } finally {
    await page.close();
  }
});

test('an earlier version comes back, and there is a way back from it', async () => {
  const page = await open('en');
  const kept = () => page.run(`document.querySelectorAll('[data-kept]').length`);
  const history = async (number, expected) => {
    await page.press('#history');
    await page.at('history');
    await page.run(`document.querySelectorAll('[data-kept]')[${number}].click()`);
    await page.until(`document.querySelector('#found') !== null && !document.body.classList.contains('working')`);
    assert.match(await page.text('#found'), expected);
  };
  const restore = async () => {
    await page.press('#restore');
    // It asks first, and a refusal changes nothing.
    await page.until(`document.activeElement.id === 'restore-yes'`);
    await page.press('#found .actions button:not(.primary)');
    await page.press('#restore');
    await page.press('#restore-yes');
    await page.at('open');
    await page.until(`document.getElementById('status').textContent === 'The earlier version is back'`);
  };
  try {
    await page.create();
    await page.press('#history');
    await page.at('history');
    assert.match(await page.text('#screen'), /There are no earlier versions yet/);
    await page.key('Escape', 'Escape');
    await page.at('open');
    await page.add('Mail');
    await page.add('Shop');
    await history(0, /^Entries that differ: 1\. Going back to this version adds 0, takes away 1 and changes 0\./);
    assert.equal(await kept(), 2);
    assert.match(await page.text('#screen .version'), /20\d\d.*Current version$/);
    await restore();
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 1`);
    await history(0, /adds 1, takes away 0 and changes 0/);
    assert.equal(await kept(), 2, 'the replaced version is in the list');
    await restore();
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 2`);
    // The list is part of an open database.
    await page.press('#history');
    await page.at('history');
    await page.key('l', 'KeyL', 2);
    await page.at('locked');
  } finally {
    await page.close();
  }
});

test('a damaged or missing file is restored from the copy by what the screen says', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.create();
    await page.add('Mail');
    const good = readFileSync(file, 'utf8');
    const other = good.replace(/"phrase": "\w+"/, '"phrase": "other"');
    for (const [title, broken] of [
      ['The file of “demo” is damaged', good.slice(0, 200)],
      ['The file of “demo” does not open', other],
      ['The file of “demo” is gone', null],
    ]) {
      await page.press('#lock');
      await page.at('locked');
      if (broken === null) rmSync(file);
      else writeFileSync(file, broken);
      await page.type('#phrase', PHRASE);
      await page.press('form [type=submit]');
      await page.at('blocked');
      await page.until(`document.querySelector('[data-version]') !== null`);
      assert.equal(await page.text('h1'), title);
      assert.match(await page.text('#versions-about'), /Restore/i);
      assert.match(await page.text('.version'), /Saved: .*20\d\d/);
      assert.equal(await page.run(`document.querySelectorAll('[data-version]').length`), 1);
      assert.equal(await page.text('[data-version]'), 'Restore this version');
      await page.press('[data-version]');
      await page.at('open');
      await page.until(`document.querySelectorAll('#entries [data-id]').length === 1`);
      assert.equal(readFileSync(file, 'utf8'), good);
      if (broken === null) continue;
      const states = join(page.folder, 'data/state');
      const copies = readdirSync(states, { recursive: true }).filter((name) => /copies.*\.kdbx$/.test(name));
      assert.ok(copies.some((name) => readFileSync(join(states, name), 'utf8') === broken), 'the broken file is kept');
    }
  } finally {
    await page.close();
  }
});

test('after a choice of version the form has its entry with only the own changes on top (F-4)', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  const foreign = async (own, change) => {
    await page.press('#edit');
    for (const [selector, value] of Object.entries(own)) await page.type(selector, value);
    writeFileSync(file, change(readFileSync(file, 'utf8')));
    await page.press('#save');
    await page.at('blocked');
    await page.until(`document.querySelector('[data-whole="0"]') !== null`);
    await page.takeFile();
    await page.at('open');
    await page.until(`document.querySelector('#editor') !== null`);
  };
  try {
    await page.create();
    await page.add('Mail');
    await foreign({ '#Password': 'own value' }, (text) => text.replace(`${MARKER}-notes`, 'external notes'));
    assert.equal(await page.value('#Notes'), 'external notes');
    assert.equal(await page.value('#Password'), 'own value');
    assert.doesNotMatch(await page.text('#editor'), /Changed both/);
    await page.type('#Notes', 'external notes and more');
    await page.press('#save');
    await page.until(`document.querySelector('#card').textContent.includes('external notes and more')`);

    // The same fields on both sides, the hidden one included.
    await foreign({ '#Password': 'mine', '#Notes': 'my notes' }, (text) => text
      .replace('external notes and more', 'other notes').replace('own value', 'other value')
      .replace(`${MARKER}-user`, 'other\\nuser'));
    assert.match(await page.text('#editor'), /Changed both by you and in the chosen version: Password, Notes\./);
    assert.deepEqual([await page.value('#Password'), await page.value('#Notes'), await page.value('#UserName')],
      ['mine', 'my notes', 'other\nuser']);
  } finally {
    await page.close();
  }
});

test('an answer to a session that is over is dropped (F-5)', async () => {
  const page = await open();
  try {
    await page.create();
    await page.add('Mail');
    // Holds back the answers to one kind of question.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.held = []; window.hold = null;
      window.__TAURI__.core.invoke = async (command, values) => {
        const answer = await invoke(command, values);
        if (values.request.op === window.hold) await new Promise((go) => window.held.push(go));
        return answer;
      }; }`);
    // One would put values back, the other the whole open screen.
    for (const [question, ask] of [
      ['entry', `document.querySelector('#entries [data-id]').click()`],
      ['state', `document.dispatchEvent(new Event('visibilitychange'))`]]) {
      await page.run(`window.hold = '${question}'; ${ask}`);
      await page.until('window.held.length > 0');
      await page.press('#lock');
      await page.at('locked');
      await page.run(`window.screens = []; new MutationObserver(() => window.screens.push(document.getElementById('screen').className))
        .observe(document.getElementById('screen'), { attributes: true });
        window.hold = null; window.held.splice(0).forEach((go) => go())`);
      await new Promise((resolve) => setTimeout(resolve, 300));
      assert.deepEqual(await page.run('window.screens'), [], question);
      page.heap = '';
      await page.send('HeapProfiler.collectGarbage');
      await page.send('HeapProfiler.takeHeapSnapshot', { reportProgress: false });
      assert.ok(!page.heap.includes(MARKER), `${question}: a value came back after locking`);
      await page.type('#phrase', PHRASE);
      await page.press('form [type=submit]');
      await page.at('open');
      await page.until(`document.querySelector('#entries [data-id]') !== null`);
    }
  } finally {
    await page.close();
  }
});

test('the lock button works while an entry is edited (F-6)', async () => {
  const page = await open();
  try {
    await page.create();
    await page.add('Mail');
    await page.press('#edit');
    // A real click: a script could press an inert button too.
    const { x, y } = await page.run(`(() => { const { x, y, width, height } = document.getElementById('lock').getBoundingClientRect();
      return { x: x + width / 2, y: y + height / 2 }; })()`);
    for (const type of ['mousePressed', 'mouseReleased']) {
      await page.send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 });
    }
    await page.at('locked');
  } finally {
    await page.close();
  }
});

test('a hidden field is not an empty one: only a shown value is changed (F-8)', async () => {
  const page = await open('en', []);
  const fields = { Title: 'demo-title', UserName: 'demo-user', URL: 'https://demo.invalid/', Notes: 'demo-private-notes\nsecond' };
  const holds = (text) => page.run(`document.documentElement.outerHTML.includes(${JSON.stringify(text)})`);
  try {
    await page.foreign([...Object.entries(fields).map((field) => [...field, true]), ['Password', 'demo-password', true]]);
    assert.match(await page.text('#entries'), /Title is hidden/);
    await page.press('#edit');
    for (const [name, value] of Object.entries(fields)) {
      assert.equal(await holds(value.split('\n')[0]), false, name);
      assert.deepEqual(await page.run(`(({ value, readOnly, placeholder }) => [value, readOnly, placeholder])(document.getElementById('${name}'))`),
        ['', true, 'Hidden. To change it, choose Show'], name);
    }
    await page.press('#save');
    await page.until(`document.getElementById('status').textContent === 'Nothing has changed'`);

    // An addition needs the value on the screen. Hiding it again loses nothing.
    await page.press('#show-Notes');
    await page.until(`document.getElementById('Notes').value !== ''`);
    assert.equal(await page.value('#Notes'), fields.Notes);
    await page.type('#Notes', `${fields.Notes} and more`);
    await page.run(`window.dispatchEvent(new Event('blur'))`);
    assert.deepEqual([await page.value('#Notes'), await holds('and more')], ['', false]);
    // Emptied on purpose, once it was seen.
    await page.press('#show-URL');
    await page.until(`document.getElementById('URL').value !== ''`);
    await page.type('#URL', '');
    await page.saved();
    assert.equal(await page.reveal('Notes'), `${fields.Notes} and more`);
    assert.equal(await page.reveal('URL'), 'empty');
    assert.equal(await page.reveal('Title'), fields.Title);
    assert.equal(await page.reveal('UserName'), fields.UserName);
    assert.equal(await page.reveal('Password'), 'demo-password');
  } finally {
    await page.close();
  }
});

test('a hidden field that was emptied stays so after a choice of version (F-8)', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.foreign([['Title', 'Mail', false], ['UserName', 'demo-user', true], ['Notes', 'demo-notes', true]]);
    await page.press('#edit');
    for (const name of ['UserName', 'Notes']) {
      await page.press(`#show-${name}`);
      await page.until(`document.getElementById('${name}').value !== ''`);
    }
    await page.type('#Notes', '');
    writeFileSync(file, readFileSync(file, 'utf8').replace('demo-user', 'other-user'));
    await page.press('#save');
    await page.at('blocked');
    await page.until(`document.querySelector('[data-whole="0"]') !== null`);
    await page.takeFile();
    await page.at('open');
    await page.until(`document.querySelector('#editor') !== null`);
    assert.doesNotMatch(await page.text('#editor'), /Changed both/);
    assert.equal(await page.value('#UserName'), '');
    await page.saved();
    assert.equal(await page.reveal('Notes'), 'empty');
    assert.equal(await page.reveal('UserName'), 'other-user');
  } finally {
    await page.close();
  }
});

// Chromium has one clipboard for all pages, so these come one after another.
describe('with the clipboard of the browser', { concurrency: 1 }, () => {
  const system = (page) => page.run('navigator.clipboard.readText()');
  const put = (page, text) => page.run(`navigator.clipboard.writeText(${JSON.stringify(text)})`);
  const select = (page, selector) => page.run(`getSelection().selectAllChildren(document.querySelector('${selector}'))`);
  const managed = (page) => page.ask('/test/clipboard');
  const prepared = async () => {
    const page = await open('en');
    await browser.send('Browser.grantPermissions', { origin: page.address, permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'] });
    await page.create();
    return page;
  };

  test('a secret is never copied past the program (F-2)', async () => {
    const page = await prepared();
    const secret = `${MARKER}-password`;
    const prevented = (selector, type) => page.run(`!document.querySelector('${selector}').dispatchEvent(
      new ${type === 'dragstart' ? 'DragEvent' : 'MouseEvent'}('${type}', { bubbles: true, cancelable: true }))`);
    const taken = async (text) => {
      await page.until(`document.getElementById('status').textContent.startsWith('Copied')`);
      assert.equal(await managed(page), text);
      assert.equal(await system(page), 'before');
      await page.ask('/test/later', 31);
      assert.equal(await managed(page), null);
      await page.run(`document.getElementById('status').textContent = ''`);
    };
    try {
      await page.add('Mail');
      await put(page, 'before');
      await page.press('[data-show=Password]');
      await page.until(`document.querySelector('[data-open]') !== null`);
      await select(page, '[data-value=Password]');
      assert.ok(await prevented('[data-value=Password]', 'dragstart'));
      assert.ok(await prevented('[data-value=Password]', 'contextmenu'));
      await page.command('copy');
      await taken(secret);

      // Ordinary text goes as in any program, unless a secret is among it.
      await select(page, '[data-value=UserName]');
      assert.equal(await prevented('[data-value=UserName]', 'dragstart'), false);
      assert.equal(await prevented('[data-value=UserName]', 'contextmenu'), false);
      await page.command('copy');
      assert.equal(await system(page), `${MARKER}-user`);
      assert.equal(await managed(page), null);
      await put(page, 'before');
      await select(page, '#card');
      await page.command('copy');
      await page.until(`document.getElementById('status').textContent.startsWith('Copied')`);
      assert.ok((await managed(page)).includes(secret));
      assert.equal(await system(page), 'before');
      await page.ask('/test/later', 31);

      await page.press('#edit');
      await page.press('#generate');
      await page.until(`document.querySelector('#Password').value.length === 20`);
      const generated = await page.value('#Password');
      const all = `document.querySelector('#Password').focus(); document.querySelector('#Password').select()`;
      await page.run(all);
      assert.ok(await prevented('#Password', 'dragstart'));
      assert.ok(await prevented('#Password', 'contextmenu'));
      await page.command('copy');
      await taken(generated);
      await page.run(all);
      await page.command('cut');
      await taken(generated);
      assert.equal(await page.value('#Password'), '');
    } finally {
      await page.close();
    }
  });

  test('a password without the flag of the file is a secret all the same (F-7)', async () => {
    const page = await open('en', []);
    await browser.send('Browser.grantPermissions', { origin: page.address, permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'] });
    const taken = async (text) => {
      await page.command('copy');
      await page.until(`document.getElementById('status').textContent.startsWith('Copied')`);
      assert.deepEqual([await managed(page), await system(page)], [text, 'before']);
      await page.ask('/test/later', 31);
      assert.equal(await managed(page), null);
      await page.run(`document.getElementById('status').textContent = ''`);
    };
    try {
      await page.foreign([['Title', 'Mail', false], ['Password', 'demo-open-password', false], ['Notes', 'demo-private-notes', true]]);
      await put(page, 'before');
      assert.equal(await page.run(`document.documentElement.outerHTML.includes('demo-open-password')`), false);
      assert.equal(await page.reveal('Password'), 'demo-open-password');
      await select(page, '[data-value=Password]');
      await taken('demo-open-password');
      // The same for any other secret that the form shows.
      await page.press('#edit');
      await page.press('#show-Notes');
      await page.until(`document.getElementById('Notes').value !== ''`);
      await page.run(`document.getElementById('Notes').focus(); document.getElementById('Notes').select()`);
      await taken('demo-private-notes');
    } finally {
      await page.close();
    }
  });

  test('several lines are kept in the password and refused elsewhere (F-3)', async () => {
    const page = await prepared();
    const key = 'first-line\nsecond-line\n';
    const paste = async (selector, text) => {
      await put(page, text);
      await page.run(`document.querySelector('${selector}').focus()`);
      await page.command('paste');
    };
    try {
      await page.press('#add');
      for (const selector of ['#Title', '#UserName', '#URL']) {
        await page.type(selector, 'kept');
        await paste(selector, key);
        await page.until(`document.getElementById('failure').textContent.includes('Nothing was pasted')`);
        assert.equal(await page.value(selector), 'kept');
      }
      await paste('#Password', key);
      await page.until(`document.getElementById('status').textContent.includes('Several lines')`);
      assert.equal(await page.run(`document.querySelector('#editor').innerHTML.includes('second-line')`), false);
      // Hidden, it can neither be changed by accident nor lost.
      await paste('#Password', 'other');
      await page.until(`document.getElementById('failure').textContent.includes('Nothing was changed')`);
      await page.press('#show-password');
      assert.equal(await page.value('#Password'), key);
      await page.press('#save');
      await page.until(`document.querySelector('[data-show=Password]') !== null && !document.body.classList.contains('working')`);
      await page.press('#lock');
      await page.at('locked');
      await paste('#phrase', `${PHRASE}\nmore`);
      await page.until(`document.getElementById('failure').textContent.includes('Nothing was pasted')`);
      assert.equal(await page.value('#phrase'), '');
      await page.type('#phrase', PHRASE);
      await page.press('form [type=submit]');
      await page.at('open');
      await page.until(`document.querySelector('#entries [data-id]') !== null`);
      await page.press('#entries [data-id]');
      await page.until(`document.querySelector('[data-show=Password]') !== null`);
      await page.press('[data-show=Password]');
      await page.until(`document.querySelector('[data-open]') !== null`);
      assert.equal(await page.text('[data-value=Password]'), key);

      const file = join(page.folder, 'base/demo.kdbx');
      assert.ok(readFileSync(file, 'utf8').includes('first-line\\nsecond-line\\n'));
    } finally {
      await page.close();
    }
  });
});

test('a group in the bin takes no new entry, and an unknown time is not shown', async () => {
  const page = await open('en');
  try {
    // A database of another program: a group in the bin, an entry without a time.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.added = [];
      window.__TAURI__.core.invoke = async (command, values) => {
        if (values.request.op === 'add') window.added.push(values.request.group);
        const answer = await invoke(command, values);
        const bin = answer.ok?.groups?.find((group) => group.bin);
        if (bin) answer.ok.groups.push({ id: 'ab'.repeat(16), parent: bin.id, name: 'Inner', bin: false });
        if (values.request.op === 'entry') answer.ok.modified = 0;
        return answer;
      }; }`);
    await page.create();
    const inner = `[...document.querySelectorAll('#groups button')].find((one) => one.textContent === 'Inner')`;
    await page.until(`${inner} !== undefined`);
    await page.run(`${inner}.click()`);
    await page.until(`${inner}.getAttribute('aria-current') === 'true'`);
    await page.add('Mail');
    assert.deepEqual(await page.run('window.added'), ['09'.repeat(16)]);
    assert.doesNotMatch(await page.text('#card'), /Changed|1970/);
  } finally {
    await page.close();
  }
});

/** The names of the groups on the left and what the page says about one. */
function grouped(page) {
  const names = () => page.run(`[...document.querySelectorAll('#groups li')].map((one) => one.textContent)`);
  const status = (text) => page.until(`document.getElementById('status').textContent === ${JSON.stringify(text)}
    && !document.body.classList.contains('working')`);
  const go = async (name) => {
    const row = `[...document.querySelectorAll('#groups li button')].find((one) => one.textContent === ${JSON.stringify(name)})`;
    await page.run(`${row}.click()`);
    await page.until(`document.activeElement === ${row} && ${row}.getAttribute('aria-current') === 'true'`);
  };
  const add = async (name) => {
    await page.press('#add-group');
    await page.type('#group-name', name);
    await page.press('#save');
    await status('The group is created');
  };
  const rows = () => page.run(`[...document.querySelectorAll('#entries .title')].map((one) => one.textContent)`);
  const enter = async (title) => {
    // The card of the same entry can be there already: wait for the new one.
    await page.run(`document.querySelector('#entry-title')?.remove();
      [...document.querySelectorAll('#entries [data-id]')].find((one) => one.textContent.startsWith('${title}')).click()`);
    await page.until(`document.querySelector('#entry-title')?.textContent === '${title}'`);
  };
  const reopen = async () => {
    await page.press('#lock');
    await page.at('locked');
    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    await page.until(`document.querySelector('#entries').childElementCount > 0`);
  };
  const recycle = async (title) => {
    await enter(title);
    await page.press('#remove');
    await page.press('#remove-yes');
    await status('The entry is in the recycle bin');
    await go('Recycle bin');
    await enter(title);
  };
  const target = () => page.run(`document.querySelector('#target').selectedOptions[0].textContent`);
  const choose = (name) => page.run(`{ const target = document.querySelector('#target');
    target.value = [...target.options].find((one) => one.textContent === ${JSON.stringify(name)}).value; }`);
  return { names, status, go, add, rows, enter, reopen, recycle, target, choose };
}

test('a group is made and renamed as text, and an entry moves into it', async () => {
  const page = await open('en');
  const markup = '<b>Cards</b> & "co"';
  try {
    await page.create();
    const { names, status, go, add, rows, enter, reopen, choose } = grouped(page);
    await page.add('Mail');
    await page.press('#move');
    await status('There is no other group. Create one first.');
    await add('Banks');
    // It is chosen, so the next one goes into it.
    await page.press('#add-group');
    assert.match(await page.text('#editor'), /Where: Banks/);
    await page.press('#save');
    await status('Enter a name for the group');
    await page.type('#group-name', markup);
    await page.key('Escape', 'Escape');
    await status('There are unsaved changes. Choose Save or Cancel.');
    await page.press('#save');
    await status('The group is created');
    assert.deepEqual(await names(), ['All entries', 'Banks', markup, 'Recycle bin']);
    assert.equal(await page.run(`document.querySelector('#groups b')`), null);

    await go('Banks');
    await page.press('#edit-group');
    assert.equal(await page.value('#group-name'), 'Banks');
    await page.press('#save');
    await status('Nothing has changed');
    await page.type('#group-name', 'My banks');
    await page.press('#save');
    await status('The group is renamed');
    for (const name of ['All entries', 'Recycle bin']) {
      await go(name);
      assert.equal(await page.run(`document.querySelector('#edit-group')`), null, name);
    }
    assert.equal(await page.run(`document.querySelector('#add-group')`), null, 'no group in the bin');

    await go('All entries');
    await enter('Mail');
    await page.press('#move');
    assert.deepEqual(await page.run(`[...document.querySelectorAll('#target option')].map((one) => one.textContent)`),
      ['Choose a group', 'My banks', `My banks / ${markup}`]);
    await page.press('#move-yes');
    await status('Choose a group');
    await choose(`My banks / ${markup}`);
    await page.press('#move-yes');
    await status(`The entry was moved. Group: My banks / ${markup}`);

    await reopen();
    assert.deepEqual(await names(), ['All entries', 'My banks', markup, 'Recycle bin']);
    await go(markup);
    assert.deepEqual(await rows(), ['Mail']);
    await enter('Mail');
    assert.equal(await page.text('[data-value=Notes]'), `${MARKER}-notes`);
    assert.equal(await page.reveal('Password'), `${MARKER}-password`);

    // Before the move, and before the new name of the group as well.
    await page.press('#history');
    await page.at('history');
    for (const [number, groups] of [[0, false], [1, true]]) {
      await page.run(`document.querySelectorAll('[data-kept]')[${number}].click()`);
      await page.until(`document.querySelectorAll('[data-kept]')[${number}].ariaExpanded === 'true' && !document.body.classList.contains('working')`);
      assert.match(await page.text('#found'), /adds 0, takes away 0 and changes 1\./);
      assert.equal((await page.text('#found')).includes('The groups differ'), groups);
    }
  } finally {
    await page.close();
  }
});

test('an entry leaves the bin for its former group, or for good after a question', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.create();
    const { status, go, add, rows, enter, recycle, target } = grouped(page);
    await add('Banks');
    await page.add('Mail');
    await recycle('Mail');
    assert.equal(await page.run(`document.querySelector('#edit, #move, #remove')`), null);
    await page.press('#return');
    assert.equal(await target(), 'Banks');
    await page.press('#return-yes');
    await status('The entry was restored. Group: Banks');
    assert.deepEqual(await rows(), []);
    await go('Banks');
    assert.deepEqual(await rows(), ['Mail']);

    await recycle('Mail');
    const before = readFileSync(file, 'utf8');
    await page.press('#purge');
    assert.match(await page.text('#entry-actions'), /The earlier versions of the file.*still hold the entry/);
    // Return twice deletes nothing.
    assert.equal(await page.run('document.activeElement.id'), 'ask-cancel');
    await page.press('#ask-cancel');
    await page.press('#purge');
    await page.key('Escape', 'Escape');
    assert.equal(await page.run(`document.querySelector('#purge-yes')`), null);
    assert.equal(readFileSync(file, 'utf8'), before);
    assert.deepEqual(await rows(), ['Mail']);
    await enter('Mail');
    await page.press('#purge');
    await page.press('#purge-yes');
    await status('The entry is deleted from the current database. The earlier versions still hold it');
    assert.deepEqual(await rows(), []);
    assert.ok(!readFileSync(file, 'utf8').includes(MARKER));
  } finally {
    await page.close();
  }
});

test('without a former group the owner chooses where an entry returns to', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    // Another program has put it into the bin and has not said from where.
    await page.ask('/test/foreign', { phrase: PHRASE, fields: [['Title', 'Mail', false]] });
    const database = JSON.parse(readFileSync(file, 'utf8'));
    Object.assign(database.database.entries[0], { group: Array(16).fill(7), former: null });
    writeFileSync(file, JSON.stringify(database));
    await page.at('start');
    await page.press('#screen .actions button:not(.primary)');
    await page.at('locked');
    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    const { status, go, add, rows, enter, target, choose } = grouped(page);
    await add('Banks');
    await go('Recycle bin');
    await enter('Mail');
    await page.press('#return');
    assert.match(await page.text('#entry-actions'), /not known or no longer there/);
    assert.equal(await target(), 'Choose a group');
    await page.press('#return-yes');
    await status('Choose a group');
    await choose('Banks');
    await page.press('#return-yes');
    await status('The entry was restored. Group: Banks');
    await go('Banks');
    assert.deepEqual(await rows(), ['Mail']);
  } finally {
    await page.close();
  }
});

test('a refused save and an event lose no new action silently', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  const foreign = (from, to) => writeFileSync(file, readFileSync(file, 'utf8').replace(from, to));
  const take = async () => {
    await page.at('blocked');
    await page.until(`document.querySelector('[data-whole="0"]') !== null`);
    assert.match(await page.text('#failure'), /^The change was not saved\. Another program/);
    await page.takeFile();
    await page.at('open');
    await page.until(`document.querySelector('#entries').childElementCount > 0`);
  };
  try {
    await page.create();
    const { names, status, go, add, rows, enter, recycle } = grouped(page);
    await add('Banks');
    await page.add('Mail');
    // The name that was entered waits for the choice of a version.
    await page.press('#add-group');
    await page.type('#group-name', 'Cards');
    foreign(`${MARKER}-notes`, 'other notes');
    await page.press('#save');
    await take();
    assert.equal(await page.value('#group-name'), 'Cards');
    assert.match(await page.text('#editor'), /Where: Banks/);
    await page.press('#save');
    await status('The group is created');
    // The chosen version may not have the group: it becomes a new one.
    await page.press('#edit-group');
    await page.type('#group-name', 'Credit cards');
    const groups = JSON.parse(readFileSync(file, 'utf8'));
    groups.database.groups.pop();
    writeFileSync(file, JSON.stringify(groups));
    await page.press('#save');
    await take();
    assert.match(await page.text('#editor'), /does not have the group/);
    await page.press('#save');
    await status('The group is created');
    assert.deepEqual(await names(), ['All entries', 'Banks', 'Credit cards', 'Recycle bin']);

    // A new entry keeps its group over the choice as well.
    await go('Banks');
    await page.press('#add');
    await page.type('#Title', 'Shop');
    foreign('other notes', 'more notes');
    await page.press('#save');
    await take();
    await page.saved();
    assert.match(await page.text('#entry-group'), /Group: Banks/);

    // A move and a deletion for good: told, and nothing has changed.
    await go('All entries');
    await enter('Mail');
    await page.press('#move');
    await page.run(`document.querySelector('#target').selectedIndex = 1`);
    foreign('more notes', 'last notes');
    await page.press('#move-yes');
    await take();
    await enter('Mail');
    assert.match(await page.text('#entry-group'), /Group: Banks/);
    await recycle('Mail');
    await page.press('#purge');
    foreign('last notes', 'final notes');
    await page.press('#purge-yes');
    await take();
    await go('Recycle bin');
    assert.deepEqual(await rows(), ['Mail']);
    await go('All entries');

    // An event during each of them: saved, and that is told.
    const { event, locked, status: told, again } = await between(page);
    const saved = async (op, action) => {
      const before = readFileSync(file, 'utf8');
      await event('after', op, action);
      await locked();
      await told('The change was saved. The database is locked');
      assert.notEqual(readFileSync(file, 'utf8'), before, op);
      await again();
    };
    await saved('add_group', async () => {
      await page.press('#add-group');
      await page.type('#group-name', 'Late');
      await page.press('#save');
    });
    assert.ok((await names()).includes('Late'));
    await saved('rename_group', async () => {
      await go('Late');
      await page.press('#edit-group');
      await page.type('#group-name', 'Later');
      await page.press('#save');
    });
    await saved('move', async () => {
      await enter('Shop');
      await page.press('#move');
      await page.run(`document.querySelector('#target').selectedIndex = 1`);
      await page.press('#move-yes');
    });
    await saved('purge', async () => {
      await go('Recycle bin');
      await enter('Mail');
      await page.press('#purge');
      await page.press('#purge-yes');
    });
    // Overtaken by the event, it is not saved, and that is told too.
    await event('before', 'move', async () => {
      await enter('Shop');
      await page.press('#move');
      await page.run(`document.querySelector('#target').selectedIndex = 1`);
      await page.press('#move-yes');
    });
    await locked();
    assert.match(await page.text('#failure'), /^The change was not saved\./);
  } finally {
    await page.close();
  }
});

const middle = (page, selector) => page.run(`(() => { const box = document.querySelector('${selector}').getBoundingClientRect();
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 }; })()`);

test('a double click on Delete for good only asks, at any scroll position (F-1)', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.create();
    const { status, go, rows, enter } = grouped(page);
    await page.press('#add');
    await page.type('#Title', 'Mail');
    await page.type('#Notes', Array.from({ length: 12 }, (_, number) => `line ${number + 1}`).join('\n'));
    await page.saved();
    await page.press('#remove');
    await page.press('#remove-yes');
    await status('The entry is in the recycle bin');
    await go('Recycle bin');
    const before = readFileSync(file);
    const untouched = async (what) => {
      await new Promise((resolve) => setTimeout(resolve, 200));
      await page.until(`!document.body.classList.contains('working')`);
      assert.ok(readFileSync(file).equals(before), what);
      assert.deepEqual(await rows(), ['Mail'], what);
      assert.notEqual(await page.run(`document.querySelector('#purge-yes')`), null, `${what}: it still asks`);
    };
    for (const [width, height] of [[1080, 720], [960, 540]]) {
      const what = `${width}x${height}`;
      await page.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
      const bottom = async () => {
        await enter('Mail');
        await page.run(`document.querySelector('#card').scrollTop = 1e6`);
      };
      // Where the answer comes to lie over the question, if there is such a place.
      await bottom();
      const places = await page.run(`(() => { const { left, right, top, bottom } = document.querySelector('#purge').getBoundingClientRect();
        const found = []; for (let x = left + 3; x < right; x += 6) for (let y = top + 3; y < bottom; y += 4) found.push({ x, y }); return found; })()`);
      await page.click(await middle(page, '#purge'), 1);
      const over = await page.run(`${JSON.stringify(places)}.filter(({ x, y }) => document.elementFromPoint(x, y)?.id === 'purge-yes')`);
      const place = over[over.length >> 1] ?? places[places.length >> 1];
      await bottom();
      await page.click(place, 1, 2);
      await untouched(`${what}, ${over.length} common places`);
    }
    // The same place by force, whatever the layout is.
    await page.run(`document.styleSheets[0].insertRule('#purge, #purge-yes { position: fixed; left: 600px; top: 300px; width: 200px; height: 40px }')`);
    const place = { x: 700, y: 320 };
    for (const [what, ...counts] of [['a double click', 1, 2], ['a triple click', 1, 2, 3], ['two clicks that the system does not join', 1, 1]]) {
      await enter('Mail');
      await page.click(place, ...counts);
      await untouched(what);
    }
    // A system can be set to a slow double click.
    await page.until(`!document.querySelector('#purge-yes').dataset.waiting`);
    await page.click(place, 2);
    await untouched('a slow double click');
    // A click of its own is an answer.
    await page.click(place, 1);
    await status('The entry is deleted from the current database. The earlier versions still hold it');
    assert.deepEqual(await rows(), []);
  } finally {
    await page.close();
  }
});

test('no other question is answered by the gesture that asked it (F-1)', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.create();
    const { status, go, add, enter, choose } = grouped(page);
    await add('Banks');
    await page.add('Mail');
    await page.run(`for (const name of ['remove', 'move', 'return', 'restore', 'purge']) {
      document.styleSheets[0].insertRule('#' + name + ', #' + name + '-yes { position: fixed; left: 600px; top: 300px; width: 200px; height: 40px; z-index: 1 }'); }`);
    const front = (name) => page.run(`document.styleSheets[0].insertRule('#${name}, #${name}-yes { z-index: 2 }', document.styleSheets[0].cssRules.length)`);
    const twice = async (name) => {
      const before = readFileSync(file);
      for (const counts of [[1, 2], [1, 1]]) {
        await front(name);
        await page.click({ x: 700, y: 320 }, ...counts);
        await new Promise((resolve) => setTimeout(resolve, 200));
        await page.until(`!document.body.classList.contains('working')`);
        assert.ok(readFileSync(file).equals(before), name);
        assert.notEqual(await page.run(`document.querySelector('#${name}-yes')`), null, name);
        if (counts[1] === 2) await page.run(`document.querySelector('#${name}-yes').nextElementSibling.click()`);
      }
      await page.until(`!document.querySelector('#${name}-yes').dataset.waiting`);
      // The only other group is chosen already.
      await page.click({ x: 700, y: 320 }, 1);
    };
    await twice('move');
    await status('The entry was moved. Group: Top level of the database');
    // A key that is held down asks and does not answer.
    const before = readFileSync(file);
    await page.run(`document.querySelector('#remove').focus()`);
    const enterKey = { key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' };
    for (let count = 0; count < 25; count += 1) {
      await page.send('Input.dispatchKeyEvent', { type: 'keyDown', ...enterKey, autoRepeat: count > 0 });
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    await page.send('Input.dispatchKeyEvent', { type: 'keyUp', ...enterKey });
    assert.ok(readFileSync(file).equals(before), 'a held key');
    assert.equal(await page.run('document.activeElement.id'), 'remove-yes');
    await page.key('Enter', 'Enter');
    await status('The entry is in the recycle bin');
    // Twice in a row is no answer either.
    await go('Recycle bin');
    await enter('Mail');
    await page.press('#return');
    await choose('Banks');
    await page.press('#ask-cancel');
    await twice('return');
    await page.until(`document.getElementById('status').textContent.startsWith('The entry was restored')`);
    await page.run(`document.querySelector('#remove').focus()`);
    const kept = readFileSync(file);
    await page.key('Enter', 'Enter');
    await page.key('Enter', 'Enter');
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.ok(readFileSync(file).equals(kept), 'Return twice');
    await page.press('#ask-cancel');
    await twice('remove');
    await status('The entry is in the recycle bin');

    await page.press('#history');
    await page.at('history');
    await page.press('[data-kept]');
    await page.until(`document.querySelector('#restore') !== null && !document.body.classList.contains('working')`);
    await twice('restore');
    await page.at('open');
    await status('The earlier version is back');
  } finally {
    await page.close();
  }
});

test('right after an event no name of a group is left in the document (F-2)', async () => {
  const page = await open('en');
  const left = () => page.run(`window.pepperVaultSecured(); document.documentElement.outerHTML`);
  try {
    await page.create();
    const { status, add, enter } = grouped(page);
    await page.add('Mail');
    await add('Synthetic bank');
    await page.press('#groups li button');
    await page.until(`document.querySelector('#entries [data-id]') !== null`);
    await enter('Mail');
    await page.press('#move');
    await page.press('#move-yes');
    await status('The entry was moved. Group: Synthetic bank');
    await page.ask('/test/event');
    assert.doesNotMatch(await left(), /Synthetic bank|Mail/);
    await page.at('locked');
    await status('The database is locked');

    // The end of a save that the event cut short is told all the same.
    const { event, locked, again } = await between(page);
    await again();
    await enter('Mail');
    await event('after', 'move', async () => {
      await page.press('#move');
      await page.press('#move-yes');
    });
    await locked();
    await status('The change was saved. The database is locked');
    // A second event, such as sleep after the locked screen, does not take it away.
    await left();
    await status('The change was saved. The database is locked');
  } finally {
    await page.close();
  }
});

test('a new group, a move and the way back need no mouse', async () => {
  const page = await open('en');
  const at = (id) => page.until(`document.activeElement.id === '${id}' && !document.body.classList.contains('working')`);
  const tab = async (id) => {
    for (let count = 0; count < 30; count += 1) {
      if (await page.run('document.activeElement.id') === id) return;
      await page.key('Tab', 'Tab');
    }
    assert.fail(`no way to ${id} by the tab key`);
  };
  const enter = () => page.key('Enter', 'Enter');
  try {
    await page.create();
    await page.add('Mail');
    // The keys go on from the entry that was just saved.
    await at('entry-title');
    await page.key('f', 'KeyF', 2);
    await tab('add-group');
    await enter();
    await at('group-name');
    await page.send('Input.insertText', { text: 'Banks' });
    await enter();
    await page.until(`document.activeElement.textContent === 'Banks' && !document.body.classList.contains('working')`);
    await page.key('f', 'KeyF', 2);
    // Every entry again, by the first row of the groups.
    await page.key('Tab', 'Tab');
    for (let count = 0; count < 10 && await page.text(':focus') !== 'All entries'; count += 1) await page.key('Tab', 'Tab');
    await enter();
    await page.until(`document.querySelector('#entries [data-id]') !== null`);
    await page.key('f', 'KeyF', 2);
    await page.key('ArrowDown', 'ArrowDown');
    await enter();
    await at('entry-title');
    await tab('move');
    await enter();
    await at('target');
    await tab('move-yes');
    await page.until(`!document.activeElement.matches("[data-waiting], [aria-disabled=true]")`);
    await enter();
    await page.until(`document.querySelector('#entry-group')?.textContent === 'Group: Banks'`);
    await at('entry-title');
    await tab('remove');
    await enter();
    await at('remove-yes');
    await page.key('Escape', 'Escape');
    await at('remove');
  } finally {
    await page.close();
  }
});

/** Take what the page offers until no question is left. Counts the answers. */
async function settle(page) {
  for (let count = 0; count < 20; count += 1) {
    if (!await page.run(`document.querySelector('#apply-yes') !== null`)) return count;
    await page.answered(() => page.press('#apply-yes'));
  }
  return assert.fail('the questions do not end');
}

/** What the window says that a place of the question becomes: its title, then
    its parts. */
async function foreseen(page, at, expected) {
  const now = () => page.run(`[document.querySelector('[data-name-of="${at}"]')?.textContent,
    ...[...document.querySelectorAll('[data-place="${at}"] > div')].map((one) => one.textContent)]`);
  for (let count = 0; count < 100; count += 1) {
    if (JSON.stringify(await now()) === JSON.stringify(expected)) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  assert.deepEqual(await now(), expected);
}

/** Wait until the screen of the import was drawn anew. */
function answering(page) {
  page.answered = async (action) => {
    await page.run(`document.querySelector('#import-counts').dataset.old = 'yes'`);
    await action();
    await page.until(`document.querySelector('#import-counts:not([data-old])') !== null`);
  };
}

const MIXED = read('import.txt');
const files = (folder) => readdirSync(folder, { recursive: true, withFileTypes: true }).filter((one) => one.isFile())
  .map((one) => join(one.parentPath, one.name)).sort();
const showAll = `document.querySelectorAll('#screen [data-show]').forEach((one) => one.click())`;

test('a mixed file: cancelled it changes nothing, confirmed it accounts for every line', async () => {
  const page = await open('en');
  answering(page);
  const base = join(page.folder, 'base/demo.kdbx');
  const source = join(page.folder, 'old/passwords.txt');
  try {
    await page.create();
    await page.add('Mail');
    // Cancelled in the dialog.
    await page.ask('/test/import', null);
    await page.press('#import');
    await page.at('open');
    const [content, before] = [readFileSync(base), files(page.folder)];

    await page.import('passwords.txt', MIXED);
    const values = ['invented-import', 'invented import', 'shop-admin', 'stage_user', 'root', 'aW52'];
    const html = () => page.run('document.documentElement.outerHTML');
    for (const value of values) assert.ok(!(await html()).includes(value), `${value} is shown unasked`);
    assert.match(await page.text('#import-counts'), /^Lines in the file: 27\..*waiting for an answer: 1\.$/);
    assert.match(await page.text('#import-open'), /line 27/);
    assert.match(await page.text('#import-left'), /Lines without an answer: 1\./);
    assert.equal(await page.run(`document.querySelector('#import-yes')`), null, 'no save before the answers');
    await page.run(showAll);
    await page.until(`document.querySelector('#import-open .secret').textContent === 'invented words without a name'`);
    // Each value is a question of its own, and this one is not the last.
    await page.until(`[...document.querySelectorAll('#screen [data-show]')].every((one) => one.hidden || one.textContent === 'Hide')`);
    await page.run(`window.dispatchEvent(new Event('blur'))`);
    assert.equal(await page.run(`document.querySelectorAll('[data-open]').length`), 0, 'the window is left');
    assert.ok(!(await html()).includes('invented words'));
    assert.equal(await settle(page), 3);
    await page.press('#import-cancel');
    await page.at('open');
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 1`);
    assert.deepEqual(readFileSync(base), content);
    assert.deepEqual(files(page.folder), [...before, source].sort());

    await page.import('passwords.txt', MIXED);
    await settle(page);
    const titles = await page.run(`[...document.querySelectorAll('.draft h3')].map((one) => one.textContent)`);
    assert.deepEqual(titles, ['Example shop', 'Example database (stage)', 'Example server', 'Example database (prod)']);
    await page.press('#import-yes');
    await page.until(`document.querySelector('#import-done') !== null && !document.body.classList.contains('working')`);
    assert.equal(await page.text('#import-result'),
      'Lines in the file: 27. Became fields: 19, notes: 2. Left out: comments 3, skipped by you 0, blank 3.');
    assert.match(await page.text('#screen'), /delete it yourself/);
    assert.equal(readFileSync(source, 'utf8'), MIXED);
    for (const file of files(page.folder)) {
      // The stand-in encrypts nothing: only the database may hold a value.
      if (file !== source && !file.endsWith('.kdbx')) assert.ok(!readFileSync(file).includes('invented-import'), file);
    }
    await page.press('#import-close');
    await page.at('open');
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 4`);
    assert.equal(await page.text('#groups [aria-current]'), 'passwords');
    await page.run(`[...document.querySelectorAll('#entries [data-id]')].find((one) => one.textContent.includes('Example server')).click()`);
    await page.until(`document.querySelector('#entry-title')?.textContent === 'Example server'`);
    assert.equal(await page.reveal('Password'), 'invented-import-two');
    assert.equal(await page.run(`document.querySelector('[data-show="Password 2"]') !== null`), true);
    assert.equal(await page.reveal('ключ'), MIXED.split('\n').slice(21, 26).join('\n'));
    assert.deepEqual(page.messages, []);
  } finally {
    await page.close();
  }
});

test('ten services without names and ten lines with two values take at most five answers', async () => {
  const page = await open('ru');
  answering(page);
  try {
    await page.create();
    const services = Array.from({ length: 10 }, (_, at) => `Service ${at}\nivan${at}\nQwerty;1/${at}\n\n`).join('');
    const mails = Array.from({ length: 10 }, (_, at) => `Gmail ${at}: demo${at} / pass-${at}\n`).join('');
    await page.import('list.txt', services + mails);
    assert.equal(await page.text('#import-scope'), 'Отмечено: 10. Всего в них строк: 30. Ответ применится ко всем отмеченным.');
    assert.equal(await page.run(`document.querySelector('label[for=place-1]').textContent`), 'Строка 2 в записи');
    // The owner sees what each part becomes before the answer, and no password.
    await foreseen(page, 0, ['Service 0', 'Логин: ivan0', 'Пароль: ••••••••']);
    await foreseen(page, 9, ['Service 9', 'Логин: ivan9', 'Пароль: ••••••••']);
    assert.ok(!(await page.run('document.documentElement.outerHTML')).includes('Qwerty;1'));
    await page.press('[data-show=item-0]');
    await foreseen(page, 0, ['Service 0', 'Логин: ivan0', 'Пароль: Qwerty;1/0']);
    await foreseen(page, 1, ['Service 1', 'Логин: ivan1', 'Пароль: ••••••••']);
    // Copied by the keys, it goes through the program like any shown secret.
    await page.run(`getSelection().selectAllChildren(document.querySelector('.places [data-open]'))`);
    await page.command('copy');
    await page.until(`document.getElementById('status').textContent.includes('30')`);
    assert.match(await page.ask('/test/clipboard'), /Qwerty;1\/0/);
    const answers = await settle(page);
    assert.ok(answers >= 1 && answers <= 5, `${answers} answers`);
    assert.equal(await page.run(`document.querySelectorAll('.draft').length`), 20);
    await page.press('#import-yes');
    await page.until(`document.querySelector('#import-done') !== null && !document.body.classList.contains('working')`);
    await page.press('#import-close');
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 20`);
    for (const [title, user, password] of [['Service 7', 'ivan7', 'Qwerty;1/7'], ['Gmail 3', 'demo3', 'pass-3']]) {
      await page.run(`[...document.querySelectorAll('#entries [data-id]')].find((one) => one.textContent.includes('${title}')).click()`);
      await page.until(`document.querySelector('#entry-title')?.textContent === '${title}'`);
      assert.equal(await page.text('[data-value=UserName]'), user);
      assert.equal(await page.reveal('Password'), password);
    }
  } finally {
    await page.close();
  }
});

test('an answer is for the ticked places, follows the choice and can be taken back', async () => {
  const page = await open('en');
  answering(page);
  const choose = (id, value) => page.run(`{ const one = document.getElementById('${id}'); one.value = '${value}';
    if (one.value !== '${value}') throw new Error('not offered'); one.dispatchEvent(new Event('change', { bubbles: true })); }`);
  try {
    await page.create();
    await page.import('list.txt', 'A: ivan / Q1\nB: petr / Q2\nC: olga / Q3\n');
    assert.equal(await page.text('#import-scope'), 'Ticked: 3, with 3 lines in all. The answer applies to every ticked one.');
    await page.press('[data-item="2"]');
    assert.equal(await page.text('#import-scope'), 'Ticked: 2, with 2 lines in all. The answer applies to every ticked one.');
    await foreseen(page, 2, ['Untitled', 'Not ticked, stays a question']);
    await foreseen(page, 1, ['B', 'Login: petr', 'Password: ••••••••']);
    await page.press('[data-show=item-0]');
    await foreseen(page, 0, ['A', 'Login: ivan', 'Password: Q1']);
    // Swapped, the login is hidden and the password would be in the open.
    await choose('part-0-1', 'password');
    await foreseen(page, 0, ['Untitled', 'This answer does not fit here. Choose something else.']);
    await choose('part-0-2', 'login');
    await foreseen(page, 0, ['A', 'Password: ivan', 'Login: Q1']);
    await foreseen(page, 1, ['B', 'Password: ••••••••', 'Login: Q2']);
    await choose('place-0', 'note');
    await foreseen(page, 0, ['Untitled', 'Notes: A: ivan / Q1']);
    // Leaving the window hides it, also if an answer of the program comes later.
    await page.run(`window.dispatchEvent(new Event('blur'))`);
    await choose('place-0', 'three');
    await foreseen(page, 0, ['A', 'Login: ivan', 'Password: ••••••••']);
    await page.answered(() => page.press('#apply-yes'));
    assert.equal(await page.run(`document.querySelectorAll('.draft').length`), 2);
    assert.equal(await page.text('#import-scope'), 'Lines in this answer: 1.');

    // Nothing ticked is no answer, and neither is a click right after a question.
    await page.answered(() => page.press('#import-undo'));
    assert.equal(await page.run(`document.querySelectorAll('.draft').length`), 0);
    await page.run(`document.querySelectorAll('[data-item]').forEach((one) => one.click())`);
    await page.press('#apply-yes');
    assert.equal(await page.text('#status'), 'Tick at least one place');
    await page.run(`document.querySelectorAll('[data-item]').forEach((one) => one.click())`);
    await page.answered(() => page.press('#apply-yes'));
    const place = await page.run(`{ const box = document.querySelector('#import-yes').getBoundingClientRect();
      ({ x: box.x + box.width / 2, y: box.y + box.height / 2 }); }`);
    await page.until(`!document.querySelector('#import-yes').dataset.waiting`);
    await page.click(place, 2);
    assert.equal(await page.run(`document.body.classList.contains('working') || document.querySelector('#import-done') !== null`), false,
      'the rest of a double click saves nothing');

    // A correction that is not applied is not lost without a word.
    await page.press('[data-correct]');
    await page.type('#draft-title', 'Shop');
    await page.press('#import-yes');
    assert.equal(await page.text('#status'), 'Apply or cancel the correction of the entry first.');
    await page.run(`document.querySelector('#draft-environment').value = 'stage'`);
    await page.answered(() => page.press('#correct-yes'));
    assert.equal(await page.text('.draft h3'), 'Shop (stage)');
    assert.equal(await page.text('.draft .environment'), 'stage, staging');

    // Both values of a line can be corrected.
    await page.press('[data-correct]');
    assert.equal(await page.run(`[...document.querySelectorAll('[data-part] option')].some((one) => ['title', 'note'].includes(one.value))`), false);
    await choose('field-0', 'password');
    await choose('field-1', 'login');
    await page.answered(() => page.press('#correct-yes'));
    await page.press('.draft [data-show=Password]');
    await page.until(`document.querySelector('.draft [data-open]')?.textContent === 'ivan'`);

    // To read the file again takes the answers away, and says so before.
    await page.press('#import-again');
    assert.match(await page.text('#screen'), /all your answers are lost/);
    await page.press('#import-back');
    assert.equal(await page.text('.draft h3'), 'Shop (stage)');
    await page.press('#import-again');
    await page.run(`document.querySelector('#kind').value = 'dotenv'`);
    await page.press('#import-read');
    await page.until(`document.querySelector('#import-counts') !== null`);
    assert.equal(await page.run(`document.querySelector('#import-undo')`), null);
    await page.press('#import-again');
    await choose('letters', 'utf16le');
    await page.press('#import-read');
    await page.until(`document.querySelector('#failure p') !== null`);
    assert.match(await page.text('#failure'), /cannot be read in this encoding/);
    assert.equal(await page.run(`document.querySelector('#import-form') !== null`), true);
  } finally {
    await page.close();
  }
});

test('every kind of question has its words, in both languages', async () => {
  const dotenv = `# a\nAPI_KEY=one # two\nB='d\\' # e\nC="f\\tg"\nD="h" i\nE="j\nF=k"\nG=$(echo 'l # m')\nG=n\nwords\nZ="open\n`;
  const blocks = 'Mail\nlogin: a\n\npassword: b\n\nMail\nlogin: c\n\nlogin: d\npassword: e\npassword: f\n\nBank\nlogin: g password: h\n\nShop\n# stage\nA_KEY=1\n# prod\nA_KEY=2\n';
  for (const language of ['ru', 'en']) {
    const page = await open(language);
    answering(page);
    try {
      await page.create();
      const asked = new Set();
      for (const [name, text] of [['app.env', dotenv], ['list.txt', blocks]]) {
        await page.import(name, text);
        for (let count = 0; await page.run(`document.querySelector('#apply-yes') !== null`); count += 1) {
          assert.ok(count < 20);
          asked.add(await page.text('#question-title'));
          await page.run(showAll);
          assert.doesNotMatch(await page.text('#screen'), /undefined|\{\w+\}|null/);
          await page.answered(() => page.press('#apply-yes'));
        }
        await page.press('#import-cancel');
        await page.at('open');
      }
      const words = Object.entries(all).filter(([key]) => /^ask_(?!offer|block)/.test(key)).map(([, pair]) => pair[language === 'ru' ? 0 : 1]);
      assert.deepEqual(words.filter((one) => !asked.has(one)), []);
      assert.deepEqual(page.messages, []);
    } finally {
      await page.close();
    }
  }
});

test('an import that cannot be saved says so and is not lost', async () => {
  const page = await open('en');
  answering(page);
  try {
    await page.create();
    await page.add('Mail');
    await page.import('passwords.txt', MIXED);
    await settle(page);
    // The program has looked at the saved database and has taken it back.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, values) => {
        if (values.request.op !== 'import_save') return invoke(command, values);
        window.__TAURI__.core.invoke = invoke;
        return { failure: { code: 'import_mismatch', saved: 'no', detail: '' } };
      }; }`);
    await page.press('#import-yes');
    await page.until(`document.querySelector('#failure p') !== null && !document.body.classList.contains('working')`);
    assert.match(await page.text('#failure'), /^The change was not saved\. .*as it was before the import/);
    assert.equal(await page.run(`document.querySelectorAll('.draft').length`), 4);

    // Another program was faster: the import waits for the choice.
    await page.ask('/test/foreign', { phrase: PHRASE, fields: [['Title', 'Theirs', false]] });
    const theirs = readFileSync(join(page.folder, 'base/demo.kdbx'));
    await page.press('#import-yes');
    await page.at('blocked');
    await page.until(`document.querySelector('[data-whole="0"]') !== null`);
    assert.match(await page.text('#failure'), /^The change was not saved\./);
    assert.match(await page.text('#screen'), /The import is not lost/);
    assert.deepEqual(readFileSync(join(page.folder, 'base/demo.kdbx')), theirs);
    await page.takeFile();
    await page.at('import');
    assert.equal(await page.run(`document.querySelectorAll('.draft').length`), 4);
    await page.press('#import-yes');
    await page.until(`document.querySelector('#import-done') !== null && !document.body.classList.contains('working')`);
    await page.press('#import-close');
    await page.at('open');
    await page.run(`document.querySelector('#groups li button').click()`);
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 5`);
  } finally {
    await page.close();
  }
});

test('an answer waits until what it does is on the screen', async () => {
  const page = await open('en');
  answering(page);
  const choose = (id, value) => page.run(`{ const one = document.getElementById('${id}'); one.value = '${value}';
    one.dispatchEvent(new Event('change', { bubbles: true })); }`);
  const blocked = () => page.run(`document.querySelector('#apply-yes').getAttribute('aria-disabled') === 'true'`);
  /** Press it as it is, and see that nothing was applied. */
  const nothing = async (why) => {
    assert.equal(await blocked(), true, why);
    await page.run(`document.querySelector('#apply-yes').focus()`);
    await page.run(`document.querySelector('#apply-yes').click()`);
    await page.key('Enter', 'Enter');
    assert.equal(await page.run(`document.activeElement.id`), 'apply-yes', 'the focus stays');
    assert.equal(await page.run('window.replies'), 0, why);
  };
  /** Let the preview number `at` of those that wait come back. */
  const release = async (at) => {
    await page.until(`window.held.length > ${at}`);
    await page.run(`window.held[${at}]()`);
  };
  try {
    await page.create();
    // The replies of the previews wait here. They can also fail.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.held = []; window.replies = 0; window.broken = false;
      window.__TAURI__.core.invoke = async (command, values) => {
        if (values.request.op === 'import_reply') window.replies += 1;
        if (values.request.op !== 'import_preview') return invoke(command, values);
        const answer = window.broken ? { failure: { code: 'internal', saved: 'no', detail: '' } } : await invoke(command, values);
        await new Promise((resolve) => window.held.push(resolve));
        return answer;
      }; }`);
    await page.import('list.txt', 'A: ivan / Q1\nB: petr / Q2\nC: olga / Q3\n');
    await page.until(`!document.querySelector('#apply-yes').dataset.waiting`);
    await nothing('no preview yet');
    assert.match(await page.text('#import-sight'), /^Preparing what this answer would do/);
    await release(0);
    await foreseen(page, 0, ['A', 'Login: ivan', 'Password: ••••••••']);
    assert.equal(await blocked(), false);
    assert.equal(await page.text('#import-sight') + await page.text('#status'), '');

    // A choice and a tick take it back, and a late reply for a former choice does not count.
    await choose('place-0', 'note');
    await nothing('another reading');
    await page.press('[data-item="2"]');
    await nothing('another tick');
    await release(1);
    await new Promise((resolve) => setTimeout(resolve, 200));
    await nothing('the reply for a former choice');
    await foreseen(page, 0, ['A', 'Login: ivan', 'Password: ••••••••']);
    await release(2);
    await foreseen(page, 0, ['Untitled', 'Notes: ••••••••']);
    assert.equal(await blocked(), false);

    // It cannot be made: the window says so and offers to try again.
    await page.run('window.broken = true');
    await choose('place-0', 'three');
    await release(3);
    await page.until(`document.querySelector('#import-retry') !== null`);
    assert.match(await page.text('#import-sight'), /^What this answer would do cannot be shown/);
    await page.until(`document.querySelector('#failure').textContent !== ''`);
    await nothing('no preview at all');
    await page.run('window.broken = false');
    await page.run(`document.querySelector('#import-retry').focus()`);
    await page.press('#import-retry');
    assert.equal(await page.run(`document.activeElement.id`), 'apply-yes', 'the focus has a place');
    await release(4);
    await foreseen(page, 0, ['A', 'Login: ivan', 'Password: ••••••••']);
    await page.answered(() => page.press('#apply-yes'));
    assert.equal(await page.run('window.replies'), 1);
    assert.equal(await page.run(`document.querySelectorAll('.draft').length`), 2);
  } finally {
    await page.close();
  }
});

test('a sign that is in no value is named before the answer', async () => {
  const page = await open('en');
  answering(page);
  try {
    await page.create();
    await page.import('list.txt', 'password: Qw(1), login: ivan\n');
    await foreseen(page, 0, ['Untitled', 'Password: ••••••••', 'Login: ivan', 'Goes into no value: ,']);
  } finally {
    await page.close();
  }
});

test('after the import the list has nothing of what was open before', async () => {
  const page = await open('en');
  answering(page);
  try {
    await page.create();
    await page.add('Mail');
    await page.type('#search', 'Mail');
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 1`);
    await page.import('list.txt', 'Shop: ivan / Q1\nBank: petr / Q2\n');
    await settle(page);
    await page.press('#import-yes');
    await page.until(`document.querySelector('#import-done') !== null && !document.body.classList.contains('working')`);
    await page.press('#import-close');
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 2`);
    assert.equal(await page.value('#search'), '');
    assert.equal(await page.text('#card h2'), '');
    assert.equal(await page.run(`document.querySelector('#entries [aria-current]')`), null);

    // It is in the database, but could not be checked: it is not offered again.
    await page.import('more.txt', 'Shop: ivan / Q1\nBank: petr / Q2\n');
    await settle(page);
    await page.run(`{ const invoke = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, values) => {
        const answer = await invoke(command, values);
        if (values.request.op !== 'import_save') return answer;
        window.__TAURI__.core.invoke = invoke;
        return { failure: { code: 'import_unchecked', saved: 'yes', detail: '' } };
      }; }`);
    await page.press('#import-yes');
    await page.until(`document.querySelector('#failure p') !== null && !document.body.classList.contains('working')`);
    assert.match(await page.text('#failure'), /The import is in the database, but it could not be checked/);
    assert.equal(await page.run(`document.querySelector('#import-yes')`), null);
    await page.until(`document.querySelectorAll('#entries [data-id]').length === 5`);
  } finally {
    await page.close();
  }
});

test('a line with two names is a question of its own, and an address with a password is hidden', async () => {
  const page = await open('en');
  answering(page);
  try {
    await page.create();
    await page.import('list.txt', 'Shop\nlogin: ivan password: Q-1\nword: Q-2\n\nBank\nlogin: petr\nurl: "https://petr:Q-3@example.org"\n');
    const seen = [];
    while (await page.run(`document.querySelector('#apply-yes') !== null`)) {
      await page.until(`document.querySelector('[data-place="0"] > div') !== null`);
      seen.push([await page.text('#question-title'), await page.text('[data-place="0"]')]);
      assert.doesNotMatch(await page.run('document.documentElement.outerHTML'), /Q-\d/);
      await page.answered(() => page.press('#apply-yes'));
    }
    const answer = (start) => seen.find(([title]) => title.startsWith(start))?.[1];
    assert.equal(answer('The line names several values'), 'Login: ivanPassword: ••••••••');
    assert.equal(answer('Do the quotes'), 'Address (hidden): ••••••••');
    assert.match(await page.text('#drafts'), /Address \(hidden\)/);
  } finally {
    await page.close();
  }
});

test('a lock during an import leaves nothing of the file on the page', async () => {
  const page = await open('en');
  answering(page);
  const held = async () => {
    page.heap = '';
    await page.send('HeapProfiler.collectGarbage');
    await page.send('HeapProfiler.takeHeapSnapshot', { reportProgress: false });
    return page.heap.includes(MARKER) || (await page.run('document.documentElement.outerHTML')).includes(MARKER);
  };
  const ways = {
    button: () => page.press('#lock'),
    idle: () => page.ask('/test/later', 301),
    event: async () => assert.equal(await secured(page), ''),
  };
  try {
    await page.create();
    for (const [way, lock] of Object.entries(ways)) {
      // Titles, values in a question, values in the table and typed text.
      await page.import('list.txt', `${MARKER}-shop\nlogin: a\npassword: ${MARKER}-one\n\n${MARKER}-bank\nlogin: b\n\n${MARKER}-x: ${MARKER}-y / ${MARKER}-z\n`);
      await page.run(showAll);
      await page.until(`document.querySelectorAll('[data-open]').length > 0
        && [...document.querySelectorAll('[data-show]:not([hidden])')].every((one) => one.closest('.row').querySelector('[data-open]'))`);
      await page.press('[data-correct]');
      await page.type('#draft-title', `${MARKER}-typed`);
      if (way === 'button') assert.ok(await held(), 'this check finds a value that is there');
      // The browser can hold elements of the former screen until it paints again.
      // Hold them all, so that this does not depend on the moment.
      await page.run(`window.kept = [...document.querySelectorAll('#screen *')]; window.kept.length`);
      await lock();
      await page.at('locked');
      assert.equal(await held(), false, way);
      // The snapshot does not have the text of an element.
      const kept = await page.run(`window.kept.map((one) => one.outerHTML + (one.value ?? '')).join('')`);
      assert.ok(kept.length > 1000 && !kept.includes(MARKER), way);
      await page.type('#phrase', PHRASE);
      await page.press('form [type=submit]');
      await page.at('open');
      await page.until(`document.querySelector('#import') !== null`);
      assert.equal(await page.text('#entries [data-id]'), '', 'nothing was saved');
    }

    // The lock comes while the import is saved: that ends first, and is told.
    const { event, locked, status } = await between(page);
    await page.import('list.txt', `Shop\nlogin: a\npassword: ${MARKER}-one\n`);
    await event('after', 'import_save', () => page.press('#import-yes'));
    await locked();
    await status('The import is saved and checked. The database is locked');
  } finally {
    await page.close();
  }
});

test('an import needs no mouse', async () => {
  const page = await open('en');
  const at = (id) => page.until(`document.activeElement.id === '${id}' && !document.body.classList.contains('working')`);
  const tab = async (id) => {
    for (let count = 0; count < 40; count += 1) {
      if (await page.run('document.activeElement.id') === id) return;
      await page.key('Tab', 'Tab');
    }
    assert.fail(`no way to ${id} by the tab key`);
  };
  const enter = () => page.key('Enter', 'Enter');
  const answer = async (id) => {
    await tab(id);
    await page.until(`!document.activeElement.matches("[data-waiting], [aria-disabled=true]")`);
    await enter();
  };
  try {
    await page.create();
    mkdirSync(join(page.folder, 'old'));
    writeFileSync(join(page.folder, 'old/passwords.txt'), 'Shop: ivan / Q1\n');
    await tab('import');
    await enter();
    await at('kind');
    await tab('import-read');
    await enter();
    await at('question-title');
    // Escape would drop the answers: it does nothing here.
    await page.key('Escape', 'Escape');
    await at('question-title');
    const unnamed = await page.run(`[...document.querySelectorAll('input, button, textarea, select')]
      .filter((one) => !(one.labels?.length || one.textContent || one.ariaLabel)).length`);
    assert.equal(unnamed, 0);
    await answer('apply-yes');
    await at('import-ready');
    await answer('import-yes');
    await at('import-done');
    await tab('import-close');
    await enter();
    await page.until(`document.activeElement.textContent === 'passwords'`);
    await page.key('l', 'KeyL', 2);
    await page.at('locked');
  } finally {
    await page.close();
  }
});

test('the keyboard is enough', async () => {
  const page = await open('en');
  const focused = () => page.run(`document.activeElement.id || document.activeElement.textContent`);
  try {
    await page.create();
    await page.add('Mail');
    await page.key('f', 'KeyF', 2);
    assert.equal(await focused(), 'search');
    await page.key('ArrowDown', 'ArrowDown');
    await page.key('Enter', 'Enter');
    await page.until(`document.activeElement.id === 'entry-title'`);
    const outline = `getComputedStyle(document.activeElement).outlineStyle`;
    await page.key('Tab', 'Tab');
    assert.equal(await page.run(outline), 'solid', 'the focus is visible');
    await page.key('n', 'KeyN', 2);
    assert.equal(await focused(), 'Title');
    await page.key('Escape', 'Escape');
    await page.until(`document.querySelector('#editor') === null`);
    await page.key('l', 'KeyL', 2);
    await page.at('locked');
    assert.equal(await focused(), 'phrase');
    const unnamed = await page.run(`[...document.querySelectorAll('input, button, textarea, select')]
      .filter((one) => !(one.labels?.length || one.textContent || one.ariaLabel)).length`);
    assert.equal(unnamed, 0);
  } finally {
    await page.close();
  }
});

/** A database with two entries, and what another device makes of its file. */
async function twoPlaces(page) {
  const file = join(page.folder, 'base/demo.kdbx');
  const copy = join(page.folder, 'base/demo (1).kdbx');
  const load = (path = file) => JSON.parse(readFileSync(path, 'utf8'));
  const entry = (database, title) => database.database.entries.find((one) => one.fields[0].value === title);
  // As with a real codec, one save makes one earlier version of an entry.
  const touched = new Set();
  const set = (database, title, name, value) => {
    const one = entry(database, title);
    if (!touched.has(one)) {
      touched.add(one);
      one.history = [...(one.history ?? []), one.modified];
      one.modified += 1;
    }
    one.fields.find((field) => field.name === name).value = value;
  };
  const store = (database, path = file) => {
    touched.clear();
    writeFileSync(path, JSON.stringify(database));
  };
  const value = (title, name) => entry(load(), title).fields.find((one) => one.name === name).value;
  const enter = async (title) => {
    const there = `document.querySelector('#card h2')?.textContent === '${title}' && document.querySelector('#edit') !== null`;
    // A second click on an open entry would draw its card anew under the form.
    if (await page.run(there)) return;
    await page.run(`[...document.querySelectorAll('#entries li button')].find((one) => one.textContent.includes('${title}')).click()`);
    await page.until(there);
  };
  const change = async (title, fields) => {
    await enter(title);
    await page.press('#edit');
    for (const [selector, text] of Object.entries(fields)) await page.type(selector, text);
    await page.saved();
  };
  const lock = async () => {
    await page.press('#lock');
    await page.at('locked');
  };
  const unlock = async () => {
    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
  };
  const compared = async (selector) => {
    await page.at('blocked');
    await page.until(`document.querySelector('${selector}') !== null`);
  };
  const opened = async () => {
    await page.at('open');
    await page.until(`document.querySelector('#entries li button') !== null`);
  };
  const status = (text) => page.until(`document.getElementById('status').textContent === ${JSON.stringify(text)}`);
  /** The place of a difference by its entry and its name on the screen. */
  const at = (about, name) => page.run(`[...document.querySelectorAll('.about')].filter((one) => one.querySelector('h2').textContent === ${JSON.stringify(about)})
    .flatMap((one) => [...one.querySelectorAll('[data-item]')]).find((one) => one.querySelector('legend').textContent === ${JSON.stringify(name)})?.dataset.item ?? null`);
  const taken = (item) => page.run(`document.querySelector('[name="take-${item}"]:checked')?.value ?? null`);
  return { file, copy, load, entry, set, store, value, enter, change, lock, unlock, compared, opened, status, at, taken };
}

test('a change of another device is named, shown on request and taken with one answer', async () => {
  for (const language of ['en', 'ru']) {
    const page = await open(language);
    try {
      const { load, set, store, change, lock, unlock, compared, opened, file } = await twoPlaces(page);
      page.saved = async () => {
        await page.press('#save');
        await page.until(`document.querySelector('#editor') === null && !document.body.classList.contains('working')`);
      };
      await page.create();
      await page.add('Shop');
      await page.add('Mail');
      await change('Shop', { '#URL': 'https://shop.example.com' });
      await lock();
      const theirs = load();
      set(theirs, 'Mail', 'Password', `${MARKER}-phone`);
      store(theirs);
      const bytes = readFileSync(file, 'utf8');
      await unlock();
      await compared('#accept-yes');
      const text = await page.text('#screen');
      const words = language === 'en'
        ? [/Another program or another device has changed the database\. Nothing has changed on this computer/, /Mail.*Password.*Changed here: In the file now/, /Accept as a whole: In the file now/]
        : [/Базу изменила другая программа или другое устройство\. На этом компьютере с тех пор ничего не менялось/, /Mail.*Пароль.*Изменено здесь: В файле сейчас/, /Принять целиком: В файле сейчас/];
      for (const word of words) assert.match(text, word);
      assert.doesNotMatch(text, /Shop/);
      assert.equal(await page.run(`document.querySelectorAll('[data-item]').length`), 1);
      assert.ok(!(await page.run('document.documentElement.outerHTML')).includes(MARKER), 'a value is shown unasked');
      await page.press('[data-show="0-0"]');
      await page.until(`document.querySelector('.about [data-open]')?.textContent === '${MARKER}-phone'`);
      // Leaving the window hides it.
      await page.run(`window.dispatchEvent(new Event('blur'))`);
      assert.ok(!(await page.text('#screen')).includes(MARKER));
      await page.press('#accept-yes');
      await opened();
      assert.equal(readFileSync(file, 'utf8'), bytes, 'the file is not written');
      assert.deepEqual(page.messages, []);
    } finally {
      await page.close();
    }
  }
});

test('changes in two places come together by the answers of the owner', async () => {
  const page = await open('en');
  try {
    const { file, copy, load, entry, set, store, value, change, lock, unlock, compared, opened, status, at, taken } = await twoPlaces(page);
    await page.create();
    await page.add('Shop');
    await page.add('Mail');
    const theirs = load();
    await change('Mail', { '#Password': 'own password', '#URL': 'own.example.com' });
    await change('Shop', { '#Notes': 'own notes' });
    await lock();
    set(theirs, 'Mail', 'Password', 'phone password');
    set(theirs, 'Mail', 'UserName', 'phone-user');
    theirs.database.entries = theirs.database.entries.filter((one) => one !== entry(theirs, 'Shop'));
    theirs.database.deleted = [entry(load(), 'Shop').id];
    theirs.database.entries.push({ ...structuredClone(entry(theirs, 'Mail')), id: Array(16).fill(5) });
    theirs.database.entries.at(-1).fields[0].value = 'Taxi';
    store(theirs, copy);
    const copied = readFileSync(copy, 'utf8');
    const before = readFileSync(file, 'utf8');
    await unlock();
    await compared('#choice-sum');
    assert.match(await page.text('#copies'), /«demo \(1\)\.kdbx».*does not change the file itself.*move it to another folder/);
    assert.match(await page.text('#common'), /compared with the earlier one/);
    const [password, user, url, shop, taxi] = [await at('Mail', 'Password'), await at('Mail', 'User name'), await at('Mail', 'Address'),
      await at('Shop', 'Entry'), await at('Taxi', 'Entry')];
    assert.deepEqual([await taken(password), await taken(user), await taken(url), await taken(shop), await taken(taxi)], [null, '1', '0', null, '1']);
    assert.match(await page.text(`[data-item="${password}"]`), /Changed in both versions/);
    assert.match(await page.text(`[data-item="${shop}"]`), /Deleted in one version and changed in the other/);

    // Nothing is written while something is open, and the first open one is there.
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#failure p') !== null`);
    assert.match(await page.text('#failure'), /Still to choose: 2\. Nothing was written/);
    assert.equal(await page.run(`document.activeElement.name`), `take-${Math.min(password, shop)}`);
    await page.press(`#take-${password}-1`);
    await page.press(`#take-${shop}-0`);
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#choice-write-yes') !== null && !document.body.classList.contains('working')`);
    const sum = await page.text('#screen');
    assert.match(sum, /Mail, Password: The copy “demo \(1\)\.kdbx”/);
    assert.match(sum, /Mail, Address: In the file now/);
    assert.match(sum, /Shop, Entry: In the file now\. Is there/);
    assert.match(sum, /Taxi, Entry: The copy “demo \(1\)\.kdbx”\. Is there\. Place: Top level of the database/);
    assert.match(sum, /Both versions stay in the copies/);
    assert.doesNotMatch(sum, /phone password|own password/);
    // Back and there again: the answers are kept.
    await page.press('#choice-back');
    assert.equal(await taken(password), '1');
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#choice-write-yes') !== null && !document.body.classList.contains('working')`);

    // The copy is still there: nothing is written, and it is not touched.
    await page.press('#choice-write-yes');
    await page.until(`document.querySelector('#failure p') !== null && !document.body.classList.contains('working')`);
    assert.match(await page.text('#failure'), /similar name/);
    assert.deepEqual([readFileSync(file, 'utf8'), readFileSync(copy, 'utf8')], [before, copied]);
    rmSync(copy);
    await page.press('#choice-write-yes');
    await opened();
    await status('The new version is written and the database is open');
    assert.deepEqual([value('Mail', 'Password'), value('Mail', 'UserName'), value('Mail', 'URL'), value('Shop', 'Notes'), value('Taxi', 'Password')],
      ['phone password', 'phone-user', 'own.example.com', 'own notes', 'phone password']);
    assert.equal(load().database.entries.length, 3);
    assert.deepEqual(page.messages, []);
  } finally {
    await page.close();
  }
});

test('a write that fails says what the file holds, and the choice can be repeated', async () => {
  const page = await open('en');
  try {
    const { load, set, store, value, change, lock, unlock, compared, opened } = await twoPlaces(page);
    await page.create();
    await page.add('Mail');
    const theirs = load();
    await change('Mail', { '#Notes': 'own notes' });
    await lock();
    set(theirs, 'Mail', 'Password', 'phone password');
    store(theirs);
    await unlock();
    await compared('#choice-sum');
    await page.run(`{ const invoke = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, values) => {
        if (values.request.op !== 'choice_write') return invoke(command, values);
        window.__TAURI__.core.invoke = invoke;
        return { failure: { code: 'disk', saved: 'no', detail: '', holds: 0 } };
      }; }`);
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#choice-write-yes') !== null`);
    await page.press('#choice-write-yes');
    await page.until(`document.querySelector('#failure p') !== null && !document.body.classList.contains('working')`);
    assert.match(await page.text('#failure'), /^The new version was not written\. The file now holds: “In the file now”\. Both versions are intact/);
    await page.press('#choice-write-yes');
    await opened();
    assert.deepEqual([value('Mail', 'Password'), value('Mail', 'Notes')], ['phone password', 'own notes']);

    // Another program is faster than the answer: everything is compared anew.
    const later = load();
    await change('Mail', { '#Notes': 'more own notes' });
    await lock();
    set(later, 'Mail', 'UserName', 'phone-user');
    store(later);
    await unlock();
    await compared('#choice-sum');
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#choice-write-yes') !== null`);
    set(later, 'Mail', 'URL', 'phone.example.com');
    store(later);
    await page.press('#choice-write-yes');
    await page.until(`document.querySelector('#failure p') !== null && !document.body.classList.contains('working')`);
    assert.match(await page.text('#failure'), /Another program changed the database file\. It was not overwritten/);
    assert.equal(value('Mail', 'URL'), 'phone.example.com');
    await compared('#choice-sum');
    assert.match(await page.text('#screen'), /Address/);
  } finally {
    await page.close();
  }
});

test('an attachment of one version goes only after a yes to it', async () => {
  const page = await open('en');
  try {
    const { load, entry, set, store, value, change, lock, unlock, compared, opened } = await twoPlaces(page);
    await page.create();
    await page.add('Mail');
    const theirs = load();
    await change('Mail', { '#Notes': 'own notes' });
    await lock();
    set(theirs, 'Mail', 'URL', 'phone.example.com');
    entry(theirs, 'Mail').attachments = [['scan.pdf', 'content']];
    store(theirs);
    await unlock();
    await compared('#choice-sum');
    // The version that has it is proposed as the base. The owner takes the other.
    assert.equal(await page.run(`document.querySelector('#foundation-0').checked`), true);
    assert.match(await page.text('#foundation'), /Mail: scan\.pdf \(an attachment that is only here: In the file now\)/);
    assert.equal(await page.text('#loses'), '');
    await page.press('#foundation-1');
    assert.match(await page.text('#loses'), /do not get into the new version: Mail: scan\.pdf/);
    await page.press('[data-whole="1"]');
    await page.until(`document.querySelector('#whole-yes') !== null`);
    assert.match(await page.text('.question'), /Mail: scan\.pdf/);
    await page.press('#whole-cancel');
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#choice-write-yes') !== null`);
    const before = readFileSync(join(page.folder, 'base/demo.kdbx'), 'utf8');
    await page.press('#choice-write-yes');
    assert.match(await page.text('#failure'), /not answered about all attachments\. Nothing was written/);
    assert.equal(readFileSync(join(page.folder, 'base/demo.kdbx'), 'utf8'), before);
    await page.press('#drop-0');
    await page.press('#choice-write-yes');
    await opened();
    assert.deepEqual([value('Mail', 'URL'), value('Mail', 'Notes'), entry(load(), 'Mail').attachments],
      ['phone.example.com', 'own notes', undefined]);
  } finally {
    await page.close();
  }
});

test('a lock during the choice leaves nothing of either version on the page', async () => {
  const page = await open('en');
  try {
    const { load, set, store, change, lock, unlock, compared } = await twoPlaces(page);
    await page.create();
    await page.add('Mail');
    const theirs = load();
    await change('Mail', { '#Notes': 'own notes' });
    await lock();
    set(theirs, 'Mail', 'Password', `${MARKER}-phone`);
    set(theirs, 'Mail', 'Title', `${MARKER}-title`);
    store(theirs);
    const values = async () => {
      page.heap = '';
      await page.send('HeapProfiler.collectGarbage');
      await page.send('HeapProfiler.takeHeapSnapshot', { reportProgress: false });
      return page.heap.includes(MARKER) || (await page.run('document.documentElement.outerHTML')).includes(MARKER);
    };
    const ways = {
      button: () => page.press('#lock'),
      key: () => page.key('l', 'KeyL', 2),
      idle: () => page.ask('/test/later', 700),
      event: async () => assert.equal(await secured(page), ''),
    };
    for (const [name, way] of Object.entries(ways)) {
      await unlock();
      await compared('#choice-sum');
      const item = await page.run(`[...document.querySelectorAll('[data-item]')].find((one) => one.querySelector('legend').textContent === 'Password').dataset.item`);
      await page.press(`[data-show="${item}-0"]`);
      await page.until(`document.querySelector('[data-open]') !== null`);
      assert.ok(await values(), 'this check finds a value that is there');
      if (name === 'event') {
        await page.press('#choice-sum');
        await page.until(`document.querySelector('#choice-write-yes') !== null`);
      }
      await way();
      await page.at('locked');
      assert.equal(await values(), false, name);
    }
  } finally {
    await page.close();
  }
});

test('a secret in the form stays hidden after a choice of version (RB-172)', async () => {
  const page = await open('en');
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.foreign([['Title', 'Mail', false], ['UserName', 'demo-user', true], ['Notes', 'demo-notes', true]]);
    await page.press('#edit');
    await page.press('#show-UserName');
    await page.until(`document.getElementById('UserName').value !== ''`);
    await page.type('#UserName', `${MARKER}-draft`);
    // The version of the other program has the field without its protection.
    const theirs = JSON.parse(readFileSync(file, 'utf8'));
    const field = theirs.database.entries[0].fields.find((one) => one.name === 'UserName');
    Object.assign(field, { protected: false, value: 'other-user' });
    writeFileSync(file, JSON.stringify(theirs));
    await page.press('#save');
    await page.at('blocked');
    await page.until(`document.querySelector('[data-whole="0"]') !== null`);
    await page.takeFile();
    await page.at('open');
    await page.until(`document.querySelector('#editor') !== null`);
    const shown = () => page.run(`document.body.innerText + [...document.querySelectorAll('input:not([type=password]), textarea')].map((one) => one.value).join()`);
    assert.ok(!(await shown()).includes(MARKER), 'the hidden draft is shown');
    assert.match(await page.text('#editor'), /Changed both by you and in the chosen version: User name/);
    await page.press('#show-UserName');
    assert.equal(await page.value('#UserName'), `${MARKER}-draft`);
    await page.press('#show-UserName');
    await page.saved();
    // It is saved with its protection, and neither the card nor the list shows it.
    const saved = JSON.parse(readFileSync(file, 'utf8')).database.entries[0].fields.find((one) => one.name === 'UserName');
    assert.deepEqual([saved.value, saved.protected], [`${MARKER}-draft`, true]);
    await page.until(`document.querySelector('#card h2') !== null && document.querySelector('#editor') === null`);
    assert.ok(!(await page.run('document.documentElement.outerHTML')).includes(MARKER), 'the saved draft is shown');
  } finally {
    await page.close();
  }
});

test('a value that the phone has put back is not taken for a change of this computer alone', async () => {
  const page = await open('en');
  try {
    const { load, set, store, value, change, lock, unlock, compared, opened, at, taken } = await twoPlaces(page);
    await page.create();
    await page.add('Mail');
    const earlier = value('Mail', 'Password');
    await change('Mail', { '#Password': 'new password' });
    await lock();
    const theirs = load();
    set(theirs, 'Mail', 'Password', earlier);
    store(theirs);
    await unlock();
    await compared('#choice-sum');
    const item = await at('Mail', 'Password');
    assert.equal(await taken(item), null, 'a version is chosen unasked');
    const text = await page.text(`[data-item="${item}"]`);
    assert.doesNotMatch(text, /Changed here/);
    assert.match(await page.text('#common'), /Where it is unclear which side has changed something, the program proposes nothing/);
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#failure p') !== null`);
    assert.match(await page.text('#failure'), /Still to choose: 1\. Nothing was written/);
    await page.press(`#take-${item}-0`);
    await page.press('#choice-sum');
    await page.until(`document.querySelector('#choice-write-yes') !== null && !document.body.classList.contains('working')`);
    await page.press('#choice-write-yes');
    await opened();
    assert.equal(value('Mail', 'Password'), earlier);
  } finally {
    await page.close();
  }
});

test('copies that cannot be compared are named, and a copy without news only has to go', async () => {
  const page = await open('en');
  try {
    const { file, copy, change, lock, unlock, compared, opened } = await twoPlaces(page);
    await page.create();
    await page.add('Mail');
    const earlier = readFileSync(file);
    await change('Mail', { '#Notes': 'own notes' });
    await lock();
    writeFileSync(copy, 'no database');
    await unlock();
    await compared('#copies-again');
    assert.match(await page.text('#copies'), /“demo \(1\)\.kdbx” is damaged or no database/);
    writeFileSync(copy, earlier);
    await page.press('#copies-again');
    await page.until(`document.querySelector('#versions-about')?.textContent.startsWith('The copy has nothing new')`);
    assert.equal(await page.run(`document.querySelectorAll('[data-whole], #choice-sum').length`), 0);
    await page.at('blocked');
    rmSync(copy);
    await page.press('#copies-again');
    await opened();
  } finally {
    await page.close();
  }
});

test('a choice by field needs no mouse', async () => {
  const page = await open('en');
  try {
    const { load, set, store, value, change, lock, unlock, compared, opened } = await twoPlaces(page);
    await page.create();
    await page.add('Mail');
    const theirs = load();
    await change('Mail', { '#Password': 'own password' });
    await lock();
    set(theirs, 'Mail', 'Password', 'phone password');
    store(theirs);
    await unlock();
    await compared('#choice-sum');
    const to = async (selector) => {
      for (let count = 0; count < 40; count += 1) {
        if (await page.run(`document.activeElement.matches('${selector}')`)) return;
        await page.key('Tab', 'Tab');
      }
      assert.fail(`the tab key does not reach ${selector}`);
    };
    await to('[name="take-0"]');
    await page.run(`document.activeElement.focus()`);
    await page.key(' ', 'Space');
    await to('[data-show="0-1"]');
    await page.key('Enter', 'Enter');
    await page.until(`document.querySelector('[data-open]')?.textContent === 'own password'`);
    await to('#choice-sum');
    await page.key('Enter', 'Enter');
    await page.until(`document.activeElement.id === 'sum'`);
    await to('#choice-write-yes');
    await page.until(`!document.activeElement.matches('[data-waiting]')`);
    await page.key('Enter', 'Enter');
    await opened();
    assert.equal(value('Mail', 'Password'), 'phone password');
  } finally {
    await page.close();
  }
});

/** A key of these tests, from its 32 bytes. */
function updateKey(byte) {
  const secret = createPrivateKey({
    key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), Buffer.alloc(32, byte)]), format: 'der', type: 'pkcs8',
  });
  return { secret, open: createPublicKey(secret).export({ format: 'der', type: 'spki' }).subarray(-32).toString('hex') };
}

/** A server with one newer version, 0.0.2, and a page of version 0.0.1 that asks it.
    `signer` is who has signed, and the page trusts the first key only. */
async function openUpdate(language, signer = 1) {
  const content = 'the new version';
  const file = { name: 'program.bin', size: content.length, sha256: createHash('sha256').update(content).digest('hex') };
  const system = { darwin: 'macos-arm64', win32: 'windows-x64' }[process.platform] ?? 'linux-x64';
  const manifest = JSON.stringify({ version: '0.0.2', notes: { ru: 'Новое: <b>кнопка</b>', en: 'New: <b>a button</b>' }, files: { [system]: file } });
  const signature = sign(null, Buffer.from(`pepper-vault update 1\n${manifest}`), updateKey(signer).secret).toString('hex');
  const site = {
    '/tags': JSON.stringify([{ ref: 'refs/tags/pepper-vault-v0.0.2' }]),
    '/download/pepper-vault-v0.0.2/update.json': JSON.stringify({ manifest, signature }),
    '/download/pepper-vault-v0.0.2/program.bin': content,
  };
  const asked = [];
  const server = createServer(({ url }, answer) => {
    asked.push(url);
    if (url in site) answer.end(site[url]);
    else answer.writeHead(404).end();
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const page = await open(language, undefined, { UPDATE_KEY: updateKey(1).open, UPDATE_PORT: String(server.address().port) });
  const program = () => readFileSync(join(page.folder, 'program/Pepper Vault'), 'utf8');
  const close = async () => {
    await page.close();
    server.close();
  };
  return { page, asked, program, close };
}

test('one press updates the program, and what is not saved is asked about first', async () => {
  const { page, asked, program, close } = await openUpdate('ru');
  const there = (selector) => page.until(`document.querySelector('${selector}') !== null`);
  try {
    // At the start and without a press.
    await there('#update-start');
    assert.equal(asked.length, 2);
    assert.match(await page.text('#version'), /^Версия 0\.0\.1 /);
    assert.match(await page.text('#update-title'), /0\.0\.2/);
    assert.equal(await page.text('#update-notes'), 'Новое: <b>кнопка</b>', 'the text is no markup');
    await page.create();
    await page.add('Mail');
    const database = join(page.folder, 'base/demo.kdbx');
    const before = readFileSync(database);

    await page.press('#edit');
    await page.type('#Notes', `${MARKER}-draft`);
    await page.press('#update-start');
    await there('#update-ask');
    assert.equal(program(), 'the former version');
    assert.equal(await page.value('#Notes'), `${MARKER}-draft`);
    await page.press('#update-keep');
    assert.equal(await page.value('#Notes'), `${MARKER}-draft`, 'the form is as it was');
    await page.press('#update-start');
    await there('#update-drop-yes');
    // A lock drops the change, and the question with it.
    await page.press('#lock');
    await page.at('locked');
    assert.equal(await page.run(`document.querySelector('#update-ask')`), null);
    await page.type('#phrase', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
    await there('#entries li button');
    // An import that is open counts as well.
    await page.import('passwords.txt', 'Shop: user / invented');
    await page.press('#update-start');
    await there('#update-ask');
    await page.press('#update-keep');
    await page.press('#import-cancel');
    await page.at('open');
    assert.equal(program(), 'the former version');

    await page.press('#update-start');
    await page.until(`document.querySelector('#update-title').textContent.startsWith('Обновление установлено')`);
    assert.equal(program(), 'the new version');
    assert.deepEqual(readFileSync(database), before);
    assert.equal(await page.run(`document.getElementById('screen').childElementCount`), 0);
    assert.ok(!(await page.run('document.documentElement.outerHTML')).includes(MARKER));
    assert.deepEqual(await page.ask('/call', { op: 'state' }), { ok: { session: 'working' } });
    assert.equal(asked.filter((url) => url.endsWith('program.bin')).length, 1, 'it is loaded once');
    assert.deepEqual(page.messages, []);
    for (const url of page.requests) assert.ok(url.startsWith(`${page.address}/`), url);
  } finally {
    await close();
  }
});

test('a change that is not saved goes with the update only after a yes', async () => {
  const { page, program, close } = await openUpdate('en');
  try {
    await page.until(`document.querySelector('#update-start') !== null`);
    assert.equal(await page.text('#update-notes'), 'New: <b>a button</b>');
    await page.create();
    await page.press('#add');
    await page.type('#Title', `${MARKER}-draft`);
    await page.press('#update-start');
    await page.until(`document.querySelector('#update-drop-yes') !== null`);
    await page.press('#update-drop-yes');
    await page.until(`document.querySelector('#update-title').textContent.startsWith('The update is installed')`);
    assert.equal(program(), 'the new version');
    assert.ok(!(await page.run('document.documentElement.outerHTML')).includes(MARKER));
  } finally {
    await close();
  }
});

test('nothing can be typed between the last look for changes and the end of the update (F-1)', async () => {
  const { page, program, close } = await openUpdate('en');
  /** What a keyboard types: nothing in an inert form takes the focus for it. */
  const tries = async () => {
    await page.run(`document.querySelector('#Notes').focus()`);
    await page.send('Input.insertText', { text: 'typed' });
  };
  const goOn = () => page.run(`{ window.stop = {}; window.held.splice(0).forEach((go) => go()); }`);
  const waits = () => page.until('window.held.length > 0');
  try {
    await page.until(`document.querySelector('#update-start') !== null`);
    await between(page);
    // Lets a test refuse the update before the program hears of it.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, values) => {
        if (values.request.op !== 'update_install' || !window.stop.refuse) return invoke(command, values);
        await new Promise((go) => window.held.push(go));
        return { failure: { code: 'update_busy', saved: 'no', detail: '' } };
      }; }`);
    await page.create();
    await page.add('Mail');
    await page.press('#edit');
    const notes = await page.value('#Notes');
    // Refused, without and with a change: the form takes keys again.
    await page.run(`window.stop = { refuse: true }`);
    await page.press('#update-start');
    await waits();
    await tries();
    assert.equal(await page.value('#Notes'), notes);
    await goOn();
    await page.until(`document.getElementById('failure').textContent.includes('loaded already')`);
    await tries();
    assert.match(await page.value('#Notes'), /typed/);
    await page.press('#update-start');
    await page.until(`document.querySelector('#update-drop-yes:not([data-waiting])') !== null`);
    await page.run(`window.stop = { refuse: true }`);
    await page.press('#update-drop-yes');
    await waits();
    await goOn();
    await page.until(`document.getElementById('failure').textContent.includes('loaded already')`);
    assert.match(await page.value('#Notes'), /typed/);
    await page.type('#Notes', notes);
    // Accepted: before the program has the request, and before its answer is back.
    await page.run(`window.stop = { before: 'update_install' }`);
    await page.press('#update-start');
    await waits();
    await tries();
    assert.equal(await page.value('#Notes'), notes);
    await page.run(`{ window.stop = { after: 'update_install' }; window.held.splice(0).forEach((go) => go()); }`);
    await waits();
    await tries();
    assert.equal(await page.value('#Notes'), notes);
    assert.equal(program(), 'the new version');
    await goOn();
    await page.until(`document.querySelector('#update-title').textContent.startsWith('The update is installed')`);
    assert.equal(await page.run('document.activeElement.id'), 'update-title');
  } finally {
    await close();
  }
});

test('after a refused replacement the page takes input only on the screen of the closed database (F-1)', async () => {
  const { page, program, close } = await openUpdate('en');
  const goOn = () => page.run(`{ window.stop = {}; window.held.splice(0).forEach((go) => go()); }`);
  const waits = () => page.until('window.held.length > 0');
  const failed = () => page.until(`document.getElementById('failure').textContent.includes('The update was not installed')`);
  /** The program really cannot replace itself: what it has loaded is gone. */
  const refused = async () => {
    await page.until(`document.querySelector('#edit') || document.querySelector('#entries [data-id]')`);
    if (!await page.run(`document.querySelector('#edit') !== null`)) await page.press('#entries [data-id]');
    await page.until(`document.querySelector('#edit') !== null`);
    await page.press('#edit');
    await page.until(`document.querySelector('#Notes') !== null`);
    await page.run(`window.stop = { before: 'update_install' }`);
    await page.press('#update-start');
    await waits();
    const folder = readdirSync(join(page.folder, 'program')).find((name) => name.includes('.update-'));
    rmSync(join(page.folder, 'program', folder, 'new'));
    await goOn();
  };
  try {
    await page.until(`document.querySelector('#update-start') !== null`);
    await between(page);
    // Only a question about the state that comes after the refusal waits.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.catches = true;
      window.__TAURI__.core.invoke = async (command, values) => {
        const answer = await invoke(command, values);
        if (window.catches && values.request.op === 'update_install') window.stop = { before: 'state' };
        return answer;
      }; }`);
    await page.create();
    await page.add('Mail');
    await refused();
    await waits();
    // The database is closed, and the page does not know it yet.
    assert.equal((await page.ask('/call', { op: 'state' })).ok.session, 'locked');
    const notes = await page.value('#Notes');
    await page.run(`document.querySelector('#Notes').focus()`);
    await page.send('Input.insertText', { text: 'typed' });
    assert.equal(await page.value('#Notes'), notes);
    await goOn();
    await page.at('locked');
    await failed();
    assert.equal(program(), 'the former version');
    await page.run(`document.querySelector('#phrase').focus()`);
    await page.send('Input.insertText', { text: PHRASE });
    assert.equal(await page.value('#phrase'), PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');

    // Without an answer about the database nobody knows whether the form is of any use:
    // it goes, and nothing takes a text until the program answers (RB-232).
    await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.broken = true; window.catches = false;
      window.__TAURI__.core.invoke = (command, values) => (window.broken && values.request.op === 'state'
        ? Promise.reject(new Error('no answer')) : invoke(command, values)); }`);
    await refused();
    await failed();
    await page.at('adrift');
    assert.equal(await page.run(`document.getElementById('screen').inert || document.body.classList.contains('working')`), false);
    assert.equal(await page.run('document.activeElement.id'), 'adrift-again');
    const typed = 'typed into a stale form';
    await page.send('Input.insertText', { text: typed });
    for (let count = 0; count < 12; count += 1) {
      await page.key('Tab', 'Tab');
      if (await page.run(`document.activeElement.matches('button, summary, input[type=checkbox]')`)) continue;
      await page.send('Input.insertText', { text: typed });
    }
    assert.equal(await page.run(`document.querySelectorAll('#screen :is(input, textarea, select)').length`), 0);
    assert.ok(!(await page.run(`document.body.textContent + [...document.querySelectorAll('input, textarea')].map((one) => one.value)`)).includes(typed));
    await page.press('#adrift-again');
    await page.until(`document.getElementById('status').textContent.startsWith('There is no answer yet')`);
    await page.at('adrift');
    // In one step: the page also asks by itself, once a second.
    await page.run(`window.broken = false; document.querySelector('#adrift-again').click()`);
    await page.at('locked');
    await page.run(`document.querySelector('#phrase').focus()`);
    await page.send('Input.insertText', { text: PHRASE });
    await page.press('form [type=submit]');
    await page.at('open');
    // By itself as well, without a press.
    await page.run('window.broken = true');
    await refused();
    await page.at('adrift');
    await page.run('window.broken = false');
    await page.at('locked');
  } finally {
    await close();
  }
});

test('the switch of the checks cannot be changed while it would be ignored (F-4)', async () => {
  const { page, close } = await openUpdate('en', 2);
  try {
    await page.until(`document.getElementById('failure').textContent.includes('signature does not fit')`);
    await between(page);
    await page.press('#update-open');
    await page.run(`window.stop = { before: 'update_check' }`);
    await page.press('#update-check');
    await page.until('window.held.length > 0');
    await page.press('#update-automatic');
    assert.equal(await page.run(`document.querySelector('#update-automatic').checked`), true);
    await page.run(`{ window.stop = {}; window.held.splice(0).forEach((go) => go()); }`);
    await page.until(`document.querySelector('#update-said') === null`);
    await page.press('#update-automatic');
    await page.until(`!document.querySelector('#update-automatic').checked`);
  } finally {
    await close();
  }
});

test('an update with another signature is refused in words, and checks can be turned off', async () => {
  const { page, asked, program, close } = await openUpdate('en', 2);
  const failure = () => page.until(`document.getElementById('failure').textContent.includes('signature does not fit')`);
  try {
    await failure();
    await page.create();
    await page.press('#update-open');
    assert.equal(await page.run(`document.querySelector('#update-start')`), null);
    await page.press('#update-check');
    await failure();
    await page.until(`document.querySelector('#update-said') === null`);
    assert.equal(program(), 'the former version');
    assert.deepEqual(readdirSync(join(page.folder, 'program')), ['Pepper Vault']);
    await page.press('#update-automatic');
    await page.until(`!document.querySelector('#update-automatic').checked`);
    // The database is open all the while.
    await page.add('Mail');
    const count = asked.length;
    await page.ask('/test/later', 48 * 3600);
    await page.send('Page.navigate', { url: page.address });
    await page.until(`document.querySelector('#version button') !== null`);
    await new Promise((resolve) => setTimeout(resolve, 500));
    assert.equal(asked.length, count);
  } finally {
    await close();
  }
});

test('a build without a key says that it does not update itself', async () => {
  const page = await open('en');
  try {
    await page.until(`document.querySelector('#update-open') !== null`);
    await page.press('#update-open');
    assert.match(await page.text('#update'), /does not update itself/);
    assert.equal(await page.run(`document.querySelector('#update-check')`), null);
    await page.press('#update-hide');
    assert.equal(await page.text('#update'), '');
  } finally {
    await page.close();
  }
});

const ACTION = 'vault://demo/stage/smoke';
const id = (number) => `${String(number).padStart(8, '0')}-ab20-4191-9694-a2c7d7a11ede`;

/** The page with a server that is only a folder: in place of `ssh` a script runs the
    command there. The relay, the channel and the command of the agent are real. */
async function openAgents(language, chromium, more = {}, home = null) {
  const room = mkdtempSync(join(tmpdir(), 'pepper-vault-server-'));
  home ??= join(room, 'home');
  mkdirSync(home, { recursive: true });
  mkdirSync(join(room, 'bin'));
  writeFileSync(join(room, 'bin/ssh'), `#!/bin/sh\nfor word; do command=$word; done\nHOME='${home}' exec sh -c "$command"\n`, { mode: 0o755 });
  const command = join(room, 'pepper-vault');
  copyFileSync(process.env.AGENT_COMMAND ?? join(here, '../target/agent/debug/pepper-vault'), command);
  writeFileSync(`${command}.sha256`, `${createHash('sha256').update(readFileSync(command)).digest('hex')}  pepper-vault\n`);
  const page = await open(language, ['standin'], { PATH: `${join(room, 'bin')}:${process.env.PATH}`, AGENT_COMMAND: command, ...more }, chromium);
  /** What the agent on the server gets. */
  const agent = (method, input) => new Promise((resolve, reject) => {
    const child = execFile(join(home, '.local/bin/pepper-vault'), [method, '--json'], { env: { HOME: home, PATH: '/usr/bin:/bin' } },
      (error, stdout) => (stdout ? resolve(JSON.parse(stdout)) : reject(error)));
    child.stdin.end(JSON.stringify(input));
  });
  const ask = (number, operation = 'run.profile', environment = 'stage') => agent('request', {
    version: '1', task_id: 'WP-CLAIMED', attempt_id: 'f83e37d8-66d4-4fd7-8cb4-aab4dac13b98', request_id: id(number),
    project: 'demo', environment, operation, profile: 'smoke',
  }).then((answer) => answer.state ?? answer.error);
  const status = (number) => agent('status', { version: '1', request_id: id(number) }).then((answer) => answer.state ?? answer.error);
  const cancel = (number) => agent('cancel', { version: '1', request_id: id(number) });
  const until = async (number, state) => {
    let last;
    for (let count = 0; count < 400; count += 1) {
      last = await status(number);
      if (last === state) return;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    assert.fail(`${number} is ${last}, not ${state}`);
  };
  /** A request, and its window. */
  const appears = async (number, operation, environment) => {
    assert.equal(await ask(number, operation, environment), 'pending');
    await page.until(`document.querySelector('#asked-no') !== null`);
  };
  const ran = () => page.ask('/test/ran');
  const ends = async (state) => {
    await page.until(`document.querySelector('#asked [data-ended]') !== null`);
    assert.equal(await page.run(`document.querySelector('#asked [data-ended]').dataset.ended`), state);
    return page.text('#asked');
  };
  const connected = () => page.until(`document.querySelector('[data-link=connected]') !== null`);
  const close = async () => {
    await page.close();
    rmSync(room, { recursive: true, force: true });
  };
  return { page, home, ask, status, cancel, until, appears, ran, ends, connected, close };
}

/** By its own buttons: a server with the command on it, an action, and requests are taken. */
async function prepared(language = 'en', chromium = browser, more = {}) {
  const all = await openAgents(language, chromium, more);
  const { page, connected } = all;
  try {
    await page.create();
    await page.add('Stage server');
    await page.press('#agents-open');
    await page.press('#server-add');
    await page.type('#server-name', 'Test stand');
    await page.type('#server-address', 'stand.example');
    await page.type('#server-account', 'deployer');
    await page.press('#server-save');
    await page.until(`document.querySelector('[data-install]')?.disabled === false`);
    await page.press('[data-install]');
    await page.until(`document.querySelector('[data-install]') === null && document.querySelector('[data-check]').disabled === false`);
    await page.press('#action-add');
    await page.until(`document.querySelector('#action-entry option') !== null`);
    await page.type('#action-project', 'demo');
    await page.run(`{ document.querySelector('#action-environment').value = 'stage';
      const entry = document.querySelector('#action-entry'); entry.selectedIndex = 0; entry.dispatchEvent(new Event('change')); }`);
    await page.type('#action-name', 'smoke');
    await page.until(`document.querySelector('[data-field=Password]') !== null`);
    await page.press('[data-field=Password] input[type=checkbox]');
    await page.run(`document.querySelector('[data-field=Password] input:not([type])').value = 'TOKEN'`);
    await page.press('[data-field=UserName] input[type=checkbox]');
    await page.run(`document.querySelector('[data-field=UserName] select').value = 'input'`);
    await page.press('#action-choose');
    await page.until(`document.querySelector('#action-program code') !== null`);
    await page.type('#action-arguments', '--quick\ntwo words');
    await page.press('#action-save');
    await page.until(`document.querySelector('[data-action]') !== null`);
    await page.press('#agents-switch');
    await connected();
    return all;
  } catch (error) {
    await all.close();
    throw error;
  }
}

test('the owner sees what an agent asks for and allows it once, and no value leaves', async () => {
  const { page, home, ask, until, appears, ran, close } = await prepared('ru');
  try {
    // The request comes over any screen.
    await page.press('#agents-back');
    await appears(1);
    const text = await page.text('#asked');
    for (const part of [ACTION, '/env', '--quick', 'two words', 'Stage server', `${MARKER}-user`, 'Пароль → переменная TOKEN',
      'Имя пользователя → стандартный ввод', 'Test stand', 'deployer', 'WP-CLAIMED', 'Не проверено', 'Осталось']) assert.ok(text.includes(part), `${part}: ${text}`);
    assert.ok(!text.includes(`${MARKER}-password`));
    await page.ask('/test/outcome', 'hold');
    await page.press('#asked-yes');
    await page.until(`document.querySelector('#asked').textContent.includes('Выполняется')`);
    assert.equal(await ask(1), 'executing');
    await page.ask('/test/outcome', 'succeeded');
    await until(1, 'succeeded');
    await page.until(`document.querySelector('#asked [data-ended=succeeded]') !== null`);
    // The same request again is the same answer, and not a second start.
    assert.equal(await ask(1), 'succeeded');
    const [one, ...more] = await ran();
    assert.deepEqual(more, []);
    assert.ok(text.includes(one.program), one.program);
    assert.deepEqual(one.arguments, ['--quick', 'two words']);
    assert.deepEqual(one.given, [['', `${MARKER}-user`], ['TOKEN', `${MARKER}-password`]]);

    await page.press('#ended-close');
    await page.press('#agents-open');
    await page.until(`document.querySelector('#journal li') !== null`);
    assert.match(await page.text('#journal'), /Выполнено/);
    page.heap = '';
    await page.send('HeapProfiler.collectGarbage');
    await page.send('HeapProfiler.takeHeapSnapshot', { reportProgress: false });
    // The journal and the lists of the application, and all that the server has.
    const base = readFileSync(join(page.folder, 'base/demo.kdbx'), 'utf8');
    assert.ok(base.includes(`${MARKER}-password`), 'this check finds a value that is there');
    const own = files(join(page.folder, 'data')).filter((file) => /access|servers|settings/.test(file.slice(page.folder.length)));
    assert.ok(own.length > 1, String(own));
    for (const file of [...own, ...files(home)]) assert.ok(!readFileSync(file).includes(`${MARKER}-password`), file);
    assert.ok(!(await page.run('document.documentElement.outerHTML')).includes(`${MARKER}-password`));
    assert.deepEqual(page.messages, []);
    for (const url of page.requests) assert.ok(url.startsWith(`${page.address}/`), url);
  } finally {
    await close();
  }
});

test('a refusal, the end of the time, a lock and Stop start nothing, and the window says why', async () => {
  const { page, ask, status, appears, ran, ends, connected, close } = await prepared();
  try {
    await appears(1);
    await page.press('#asked-no');
    await page.until(`document.querySelector('#asked').textContent === ''`);
    assert.equal(await page.text('#status'), 'Refused');
    assert.equal(await status(1), 'denied');

    await appears(2);
    // The owner works meanwhile, or the idle minutes would lock the database first.
    await page.ask('/test/later', 200);
    await page.ask('/call', { op: 'list', group: null, query: '' });
    await page.until(`document.querySelector('#asked-time').textContent.includes(' 1:') || document.querySelector('#asked-time').textContent.startsWith('1:')`);
    await page.ask('/test/later', 101);
    assert.match(await ends('expired'), /No answer for five minutes/);
    assert.equal(await status(2), 'expired');
    await page.press('#ended-close');

    const unlock = async () => {
      await page.type('#phrase', PHRASE);
      await page.press('form [type=submit]');
      await page.at('open');
    };
    await appears(3);
    await page.press('#agents-back');
    await page.press('#lock');
    await page.at('locked');
    assert.match(await ends('revoked'), /nothing was started.*The database was locked or changed/);
    assert.equal(await ask(4), 'LOCKED');
    await page.press('#ended-close');
    await unlock();

    await appears(5);
    await page.press('#agents-open');
    await page.press('#agents-switch');
    assert.match(await ends('revoked'), /Requests were stopped/);
    await page.press('#ended-close');
    // The agent cannot reach the application any more.
    assert.equal(await ask(6), 'UNAVAILABLE');
    await page.press('#agents-switch');
    await connected();
    assert.equal(await status(5), 'revoked');
    assert.deepEqual(await ran(), []);
  } finally {
    await close();
  }
});

test('a change of the action revokes its request, and the next one shows the change', async () => {
  const { page, status, appears, ran, ends, connected, until, close } = await prepared();
  try {
    await appears(1);
    assert.ok((await page.text('#asked')).includes('--quick'));
    await page.press(`[data-edit]`);
    await page.until(`document.querySelector('[data-field=Password] input:checked') !== null`);
    // The form shows the action as it is.
    assert.equal(await page.value('#action-arguments'), '--quick\ntwo words');
    assert.equal(await page.run(`document.querySelector('[data-field=UserName] select').value`), 'input');
    await page.press('[data-field=UserName] input[type=checkbox]');
    await page.type('#action-arguments', '--slow');
    await page.press('#action-save');
    assert.match(await ends('revoked'), /The action was changed/);
    await page.press('#ended-close');
    await connected();
    assert.equal(await status(1), 'revoked');
    assert.deepEqual(await ran(), []);

    await appears(2);
    const text = await page.text('#asked');
    assert.ok(text.includes('--slow') && !text.includes('--quick') && !text.includes('standard input'), text);
    await page.press('#asked-yes');
    await until(2, 'succeeded');
    const [one, ...more] = await ran();
    assert.deepEqual(more, []);
    assert.deepEqual([one.arguments, one.given], [['--slow'], [['TOKEN', `${MARKER}-password`]]]);
  } finally {
    await close();
  }
});

test('keys and a click at the moment a request appears allow nothing', async () => {
  const { page, status, appears, ran, close } = await prepared();
  const press = async (key) => {
    const params = { key, code: key === ' ' ? 'Space' : key, windowsVirtualKeyCode: key === ' ' ? 32 : 13, text: key === ' ' ? ' ' : '\r' };
    for (const type of ['keyDown', 'keyUp']) await page.send('Input.dispatchKeyEvent', { type, ...params });
  };
  try {
    await page.press('#agents-back');
    await page.press('#add');
    await page.run(`document.querySelector('#Notes').focus()`);
    await appears(1);
    // Whoever types goes on typing, and the keys go where they went before.
    for (const key of ['Enter', ' ', 'Enter', ' ']) await press(key);
    assert.equal(await page.run('document.activeElement.id'), 'Notes');
    assert.equal(await page.value('#Notes'), '\n \n ');
    assert.equal(await status(1), 'pending');
    await page.press('#asked-no');
    await page.until(`document.querySelector('#asked').textContent === ''`);

    // Even on the button itself: nothing in the first moment, and Enter never.
    await page.run(`void (window.early = new Promise((resolve) => new MutationObserver(() => {
      const button = document.querySelector('#asked-yes');
      if (!button) return;
      button.focus();
      resolve(button.matches('[data-waiting]'));
    }).observe(document.getElementById('asked'), { childList: true })))`);
    await appears(2);
    assert.equal(await page.run('window.early'), true);
    // In one step: a click after that moment would be an answer.
    await page.run(`{ const button = document.querySelector('#asked-yes'); if (button.matches('[data-waiting]')) button.click(); }`);
    await press('Enter');
    await page.until(`!document.querySelector('#asked-yes').matches('[data-waiting]')`);
    assert.equal(await page.run('document.activeElement.id'), 'asked-yes');
    for (let count = 0; count < 3; count += 1) await press('Enter');
    await new Promise((resolve) => setTimeout(resolve, 300));
    assert.equal(await status(2), 'pending');
    assert.deepEqual(await ran(), []);
    // The second click of a double one, for something that lay here before.
    await page.click(await middle(page, '#asked-yes'), 2);
    assert.equal(await status(2), 'pending');
    await page.key('Escape', 'Escape');
    await page.until(`document.querySelector('#asked').textContent === ''`);
    assert.equal(await status(2), 'denied');
    assert.deepEqual(await ran(), []);
  } finally {
    await close();
  }
});

test('an unknown result waits for the owner, and the journal is there by project', async () => {
  const { page, ask, status, appears, ran, ends, until, close } = await prepared();
  try {
    await page.ask('/test/outcome', 'unknown');
    await appears(1);
    await page.press('#asked-yes');
    assert.match(await ends('unknown'), /Result not known/);
    await page.press('#ended-close');
    await page.until(`document.querySelector('#unsettled li') !== null`);
    // Nothing repeats it before the owner has said how it ended.
    assert.equal(await ask(2), 'BUSY');
    await page.until(`!document.querySelector('[data-settle=not]').matches('[data-waiting]')`);
    await page.press('[data-settle=not]');
    await page.until(`document.querySelector('#unsettled') === null`);
    assert.equal(await status(1), 'failed');
    await page.ask('/test/outcome', 'succeeded');
    await appears(3);
    await page.press('#asked-yes');
    await until(3, 'succeeded');
    assert.equal((await ran()).length, 2);

    await page.until(`document.querySelector('#journal')?.textContent.includes('By your answer')`);
    assert.deepEqual(await page.run(`[...document.querySelectorAll('#journal-project option')].map((one) => one.value)`), ['', 'demo']);
    await page.run(`{ const project = document.querySelector('#journal-project'); project.value = 'demo'; project.dispatchEvent(new Event('change')); }`);
    await page.until(`document.querySelector('#journal-project')?.value === 'demo' && document.querySelector('#journal li') !== null`);
    // Locked, the page keeps no name of an entry.
    await page.press('#agents-back');
    await page.press('#lock');
    await page.at('locked');
    // The former button is off until the page has asked anew.
    await page.until(`document.querySelector('#agents-open:not(:disabled)') !== null`);
    await page.press('#agents-open');
    await page.until(`document.querySelector('[data-action]') !== null`);
    assert.doesNotMatch(await page.text('#agents'), /Stage server|synthetic/);
    assert.equal(await page.run(`document.querySelector('#action-add').disabled`), true);
  } finally {
    await close();
  }
});

test('a press that spans the change of the card allows nothing (WP-APP-19 F-1)', async () => {
  const { page, ask, status, cancel, until, appears, ran, close } = await prepared();
  const space = (type) => page.send('Input.dispatchKeyEvent', { type, key: ' ', code: 'Space', windowsVirtualKeyCode: 32, text: type === 'keyDown' ? ' ' : undefined });
  const mouse = (type, { x, y }) => page.send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 });
  const waits = (yes) => page.until(`document.querySelector('#asked-yes').matches('[data-waiting]') === ${yes}`);
  const nothing = async () => {
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal(await status(2), 'pending');
    assert.deepEqual(await ran(), []);
  };
  try {
    await page.press('#agents-back');
    await appears(1);
    assert.equal(await ask(2), 'pending');
    await page.until(`document.querySelector('#asked-more').textContent === 'More waiting: 1'`);
    await waits(false);
    await page.run(`document.querySelector('#asked-yes').focus()`);
    await cancel(1);
    await waits(true);
    assert.equal(await page.run(`document.querySelector('#asked').contains(document.activeElement)`), false);
    await space('keyDown');
    await waits(false);
    await space('keyUp');
    await nothing();
    // Each return of the card is a first moment too. With the focus on the button.
    const again = async () => {
      await page.press('#asked-aside');
      await page.press('#asked-back');
      await page.run(`document.querySelector('#asked-yes').focus()`);
    };
    await again();
    await space('keyDown');
    assert.equal(await page.run(`document.querySelector('#asked-yes').matches('[data-waiting]')`), true);
    await waits(false);
    await space('keyUp');
    await nothing();
    await again();
    const place = await middle(page, '#asked-yes');
    await mouse('mousePressed', place);
    assert.equal(await page.run(`document.querySelector('#asked-yes').matches('[data-waiting]')`), true);
    await waits(false);
    await mouse('mouseReleased', place);
    await nothing();
    // A press of its own does allow.
    await space('keyDown');
    await space('keyUp');
    await until(2, 'succeeded');
    assert.equal((await ran()).length, 1);
    assert.equal(await status(1), 'revoked');
  } finally {
    await close();
  }
});

const space = (page, type, more = {}) => page.send('Input.dispatchKeyEvent', { type, key: ' ', code: 'Space', windowsVirtualKeyCode: 32, text: type === 'keyDown' ? ' ' : undefined, ...more });
const early = (page, yes) => page.until(`document.querySelector('#asked-yes').matches('[data-waiting]') === ${yes}`);
/** The card of a request anew, in its first moment. */
async function anew(page) {
  await page.press('#asked-aside');
  await page.press('#asked-back');
  assert.equal(await page.run(`document.querySelector('#asked-yes').matches('[data-waiting]')`), true);
}

test('an early press allows nothing after the focus was lost and came back (WP-APP-19 F-4)', async () => {
  // Its own browser: a page of another test would take the focus as well.
  const alone = start();
  const { page, ask, status, cancel, appears, ran, close } = await prepared('en', alone).catch(async (error) => { await stop(alone); throw error; });
  const mouse = (type, { x, y }) => page.send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 });
  const nothing = async () => {
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal(await status(2), 'pending');
    assert.deepEqual(await ran(), []);
  };
  try {
    await page.send('Emulation.setDeviceMetricsOverride', { width: 1080, height: 720, deviceScaleFactor: 1, mobile: false });
    // Only what reaches the button counts.
    await page.run(`window.blurs = 0; window.on = { pointerdown: 0, click: 0 };
      window.addEventListener('blur', () => { window.blurs += 1; });
      for (const name of Object.keys(window.on)) window.addEventListener(name, (event) => { if (event.target.id === 'asked-yes') window.on[name] += 1; }, true)`);
    await page.press('#agents-back');
    await appears(1);
    assert.equal(await ask(2), 'pending');
    await page.until(`document.querySelector('#asked-more').textContent === 'More waiting: 1'`);
    await early(page, false);
    await cancel(1);
    await early(page, true);
    // The press begins in the first moment, and another page takes the focus before it ends:
    // without a screen a second window of Chromium does not take it.
    await page.run(`document.querySelector('#asked-yes').scrollIntoView()`);
    await mouse('mousePressed', await middle(page, '#asked-yes'));
    assert.equal(await page.run(`document.querySelector('#asked-yes').matches('[data-waiting]')`), true);
    assert.deepEqual(await page.run('window.on'), { pointerdown: 1, click: 0 });
    assert.equal(await page.run('window.blurs'), 0);
    await page.send('Emulation.setFocusEmulationEnabled', { enabled: false });
    await alone.send('Target.activateTarget', await alone.send('Target.createTarget', { url: 'about:blank' }));
    await page.until('window.blurs > 0');
    await page.send('Page.bringToFront');
    await page.send('Emulation.setFocusEmulationEnabled', { enabled: true });
    await early(page, false);
    await mouse('mouseReleased', await middle(page, '#asked-yes'));
    assert.deepEqual(await page.run('window.on'), { pointerdown: 1, click: 1 });
    await nothing();

    // A key that was down before the button had the focus.
    await anew(page);
    await page.run('document.activeElement.blur()');
    await space(page, 'keyDown');
    await early(page, false);
    await page.run(`document.querySelector('#asked-yes').focus()`);
    await space(page, 'keyDown', { autoRepeat: true });
    await space(page, 'keyUp');
    await nothing();
  } finally {
    await close();
    await stop(alone);
  }
});

test('after a release that never came the next click or key answers at once (WP-APP-19 S-10)', async () => {
  const { page, until, appears, ran, close } = await prepared();
  try {
    await page.press('#agents-back');
    await appears(1);
    await anew(page);
    await page.run(`document.querySelector('#asked-yes').focus()`);
    await space(page, 'keyDown');
    await early(page, false);
    await page.run(`document.querySelector('#asked-yes').blur()`);
    await page.click(await middle(page, '#asked-yes'), 1);
    await until(1, 'succeeded');
    assert.equal((await ran()).length, 1);

    // The same with a pointer, and one press of the space bar.
    await page.until(`document.querySelector('#ended-close') !== null`);
    await page.press('#ended-close');
    await appears(2);
    await anew(page);
    await page.run(`document.querySelector('#asked-yes').dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, pointerId: 77 }))`);
    await early(page, false);
    await page.run(`document.querySelector('#asked-yes').focus()`);
    await space(page, 'keyDown');
    await space(page, 'keyUp');
    await until(2, 'succeeded');
    assert.equal((await ran()).length, 2);
  } finally {
    await close();
  }
});

/** Ask a question by these buttons, with the focus on its answer, and say where that
    is. In one step, so that a slow computer still presses in the first moment. The
    page notes for each press whether it was in time. */
const asks = (page, yes, ...buttons) => page.run(`(async () => {
  for (const selector of ${JSON.stringify(buttons)}) document.querySelector(selector)?.click();
  const end = Date.now() + 5000;
  while (!document.querySelector('${yes}')) {
    if (Date.now() > end) throw new Error('no question ${yes}');
    await new Promise(requestAnimationFrame);
  }
  const answer = document.querySelector('${yes}');
  window.clicks = 0;
  window.early = null;
  answer.addEventListener('click', () => { window.clicks += 1; });
  for (const name of ['keydown', 'pointerdown']) answer.addEventListener(name, () => { window.early ??= answer.matches('[data-waiting]'); });
  answer.scrollIntoView({ block: 'nearest' });
  answer.focus();
  const box = answer.getBoundingClientRect();
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
})()`);

test('Enter during a held early press does not let it answer anything (RB-246)', async () => {
  const { page, status, until, appears, ran, close } = await prepared();
  const mouse = (type, { x, y }) => page.send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 });
  /** Enter comes while a press of the first moment is still held. How often the
      browser has clicked for that, so that a test without a click is seen. */
  const clicks = async (yes, ...buttons) => {
    const counts = [];
    for (const held of ['space', 'mouse']) {
      const place = await asks(page, yes, ...buttons);
      await (held === 'space' ? space(page, 'keyDown') : mouse('mousePressed', place));
      assert.equal(await page.run('window.early'), true);
      await page.until(`!document.querySelector('${yes}').matches('[data-waiting]')`);
      await page.run(`document.querySelector('${yes}').focus()`);
      await page.key('Enter', 'Enter');
      await (held === 'space' ? space(page, 'keyUp') : mouse('mouseReleased', place));
      await new Promise((resolve) => setTimeout(resolve, 200));
      counts.push(await page.run('window.clicks'));
    }
    return counts;
  };
  try {
    // A question of the owner: Enter clicks at once, and so does the end of the mouse press.
    await page.press('#agents-back');
    // The entry is still open. Another click on it would draw it anew over the question.
    await page.until(`document.querySelector('#remove') !== null`);
    assert.deepEqual(await clicks('#remove-yes', '#ask-cancel', '#remove'), [1, 2]);
    assert.equal(await page.run(`document.querySelectorAll('#entries [data-id]').length`), 1);
    assert.equal(await page.run(`document.querySelector('#remove-yes') !== null`), true);
    // Of an agent: Enter alone never allows there.
    await appears(1);
    assert.deepEqual(await clicks('#asked-yes', '#asked-aside', '#asked-back'), [1, 1]);
    assert.equal(await status(1), 'pending');
    assert.deepEqual(await ran(), []);
    // Nothing is held any more, and a press of its own answers.
    await space(page, 'keyDown');
    await space(page, 'keyUp');
    await until(1, 'succeeded');
    await page.until(`document.querySelector('#ended-close') !== null`);
    await page.press('#ended-close');
    await page.run(`document.querySelector('#remove-yes').focus()`);
    await page.key('Enter', 'Enter');
    await page.until(`document.querySelector('#entries [data-id]') === null`);
  } finally {
    await close();
  }
});

test('after a refused early press the next click without a press answers at once (RB-245)', async () => {
  const { page, status, until, appears, ran, close } = await prepared();
  const mouse = (type, { x, y }) => page.send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 });
  const early = async (press) => {
    await press(await asks(page, '#asked-yes', '#asked-aside', '#asked-back'));
    assert.equal(await page.run('window.early'), true);
    await page.until(`!document.querySelector('#asked-yes').matches('[data-waiting]')`);
  };
  /** As a screen reader does it: a click, and no press before it. */
  const plain = async (number) => {
    assert.equal(await status(number), 'pending');
    await page.run(`document.querySelector('#asked-yes').click()`);
    await until(number, 'succeeded');
    assert.equal((await ran()).length, number);
    await page.until(`document.querySelector('#ended-close') !== null`);
    await page.press('#ended-close');
  };
  try {
    await page.press('#agents-back');
    await appears(1);
    await early((place) => page.click(place, 1));
    await plain(1);
    await appears(2);
    await early(async () => {
      await space(page, 'keyDown');
      await space(page, 'keyUp');
    });
    await plain(2);
    // The press ends elsewhere, and there is no click at all.
    await appears(3);
    await early(async (place) => {
      await mouse('mousePressed', place);
      await mouse('mouseReleased', { x: 2, y: 2 });
    });
    await plain(3);
  } finally {
    await close();
  }
});

test('the card and the list show every character that the program gets (WP-APP-19 F-2)', async () => {
  const { page, until, appears, ran, connected, close } = await prepared();
  const given = ['  two  words  ', 'two words', '', ' ', 'tab\there', 'zero\u200bwidth', 'no\u00a0break', '\u202eback'];
  // As it is seen: what cannot be seen has a sign, and the rest is there with every space.
  const seen = (text) => text.replace(/\t/g, '\\t').replace(/[\u200b\u00a0\u202e]/g, (sign) => `U+${sign.codePointAt(0).toString(16).toUpperCase().padStart(4, '0')}`);
  const shown = (place) => page.run(`[...document.querySelectorAll('${place} [data-arguments] .exact')].map((one) => one.innerText)`);
  try {
    await page.press('[data-edit]');
    await page.until(`document.querySelector('[data-field=Password] input:checked') !== null`);
    await page.type('#action-arguments', given.join('\n'));
    await page.press('#action-save');
    await page.until(`document.querySelector('[data-action]') !== null`);
    assert.deepEqual(await shown('[data-action]'), given.map(seen));
    // The form gives back the same.
    await page.press('[data-edit]');
    await page.until(`document.querySelector('[data-field=Password] input:checked') !== null`);
    await page.press('#action-save');
    await page.until(`document.querySelector('[data-action]') !== null`);
    await connected();
    await appears(1);
    const card = await shown('#asked');
    const boxes = await page.run(`[...document.querySelectorAll('#asked [data-arguments] .exact')].map((one) => {
      const style = getComputedStyle(one); return [one.getBoundingClientRect().width, style.borderLeftWidth, style.borderRightWidth]; })`);
    assert.ok(boxes.every(([width, ...sides]) => width > 2 && sides.every((side) => side === '1px')), JSON.stringify(boxes));
    assert.ok(boxes[0][0] > boxes[1][0] && boxes[3][0] > boxes[2][0], JSON.stringify(boxes));
    assert.match(await page.run(`document.querySelectorAll('#asked [data-arguments] li')[2].innerText`), /empty/);
    assert.ok(await page.run(`[...document.querySelectorAll('#asked .exact')].some((one) => one.innerText === 'TOKEN')`));
    await page.press('#asked-yes');
    await until(1, 'succeeded');
    const [one] = await ran();
    assert.deepEqual(one.arguments, given);
    assert.deepEqual(card, one.arguments.map(seen));

    // No such path can be made here, so the answer of the program is changed.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.__TAURI__.core.invoke = async (command, values) => {
      const answer = await invoke(command, values);
      if (values.request.op === 'agents_state') for (const one of [...answer.ok.actions, ...answer.ok.waiting]) one.program = '/opt/a  b \\n';
      return answer; }; }`);
    await appears(2);
    for (const place of ['#asked', '[data-action]']) {
      await page.until(`document.querySelector('${place} .exact').innerText.startsWith('/opt')`);
      assert.equal(await page.run(`document.querySelector('${place} .exact').innerText`), '/opt/a  b \\n');
    }
  } finally {
    await close();
  }
});

test('a late answer about an entry does not touch the form (WP-APP-19 F-3)', async () => {
  const { page, close } = await prepared();
  const choose = (title) => page.run(`{ const entry = document.querySelector('#action-entry');
    entry.selectedIndex = [...entry.options].findIndex((one) => one.text.startsWith('${title}')); entry.dispatchEvent(new Event('change')); }`);
  const disabled = () => page.run(`document.querySelector('#action-save').disabled`);
  try {
    await page.press('#agents-back');
    await page.add('Other');
    await page.press('#agents-open');
    await page.press('[data-edit]');
    await page.until(`document.querySelectorAll('#action-entry option').length === 2 && document.querySelector('[data-field=Password] input:checked') !== null`);
    await between(page);
    await page.run(`window.stop = { after: 'entry' }`);
    await choose('Other');
    await page.until('window.held.length === 1');
    assert.equal(await disabled(), true);
    assert.equal(await page.run(`document.querySelectorAll('#action-chosen li').length`), 0);
    await page.run('window.stop = {}');
    await choose('Stage server');
    await page.until(`document.querySelector('[data-field=Password] input:checked') !== null`);
    assert.equal(await disabled(), false);
    await page.press('[data-field=URL] input[type=checkbox]');
    await page.run('window.held.splice(0).forEach((go) => go())');
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal(await page.run(`document.querySelector('[data-field=URL] input').checked`), true);
    await page.press('#action-save');
    await page.until(`document.querySelector('[data-action]') !== null`);
    const [action] = (await page.ask('/call', { op: 'agents_state' })).ok.actions;
    assert.equal(action.entry.title, 'Stage server');
    assert.deepEqual(action.fields.map(({ name }) => name).sort(), ['Password', 'URL', 'UserName']);
  } finally {
    await close();
  }
});

test('a request that is put aside goes on waiting and comes back (WP-APP-19 S-1)', async () => {
  const { page, ask, status, until, appears, ran, close } = await prepared();
  const reached = (selector) => page.run(`(() => { const one = document.querySelector('${selector}'); const { x, y, width, height } = one.getBoundingClientRect();
    return one.contains(document.elementFromPoint(x + width / 2, y + height / 2)); })()`);
  try {
    await page.send('Emulation.setDeviceMetricsOverride', { width: 1080, height: 720, deviceScaleFactor: 1, mobile: false });
    await page.press('#agents-back');
    await page.press('#edit');
    await page.type('#Title', 'Stage server, changed');
    await appears(1);
    const top = () => page.run(`document.querySelector('#screen').getBoundingClientRect().top`);
    const before = await top();
    await page.click(await middle(page, '#asked-aside'), 1);
    await page.until(`document.querySelector('#asked').textContent === ''`);
    assert.equal(await top(), before);
    for (const button of ['#save', '#cancel']) {
      await page.run(`document.querySelector('${button}').scrollIntoView()`);
      assert.equal(await reached(button), true, button);
    }
    assert.match(await page.text('#asked-back'), /^A request waits, 4:5\d left$/);
    const time = await page.text('#asked-back');
    await page.until(`document.querySelector('#asked-back').textContent !== '${time}'`);
    assert.equal(await page.value('#Title'), 'Stage server, changed');
    assert.equal(await status(1), 'pending');
    // Another request has a card of its own, and the first one stays aside after it.
    assert.equal(await ask(2), 'pending');
    await page.until(`document.querySelector('#asked-no') !== null`);
    await page.press('#asked-no');
    await page.until(`document.querySelector('#asked').textContent === ''`);
    assert.deepEqual([await status(1), await status(2)], ['pending', 'denied']);
    await page.press('#asked-back');
    assert.equal(await page.run(`document.querySelector('#asked-back')`), null);
    await page.press('#asked-yes');
    await until(1, 'succeeded');
    assert.equal((await ran()).length, 1);
  } finally {
    await close();
  }
});

test('a lock over the section leads to the phrase and says why the request ended (WP-APP-19 S-4)', async () => {
  const { page, appears, ran, ends, close } = await prepared();
  try {
    await appears(1);
    assert.equal(await page.run(`document.querySelector('#agents').hidden`), false);
    assert.equal(await page.ask('/test/event'), true);
    // At once, before the page has asked anything.
    assert.deepEqual(await page.run(`window.pepperVaultSecured(); [document.querySelector('#agents').hidden, document.querySelector('#screen').hidden]`), [true, false]);
    await page.at('locked');
    assert.equal(await page.run(`document.activeElement.id`), 'phrase');
    assert.match(await ends('revoked'), /The database was locked or changed/);
    assert.equal(await page.run(`document.querySelector('#phrase').checkVisibility()`), true);
    assert.deepEqual(await ran(), []);
  } finally {
    await close();
  }
});

/** An HTTPS server that notes every request, with a certificate of its own. */
async function api() {
  const folder = mkdtempSync(join(tmpdir(), 'pepper-vault-api-'));
  const [certificate, key, log] = ['certificate', 'key', 'log'].map((name) => join(folder, name));
  writeFileSync(join(folder, 'settings'), '[req]\nprompt = no\ndistinguished_name = name\nx509_extensions = use\n[name]\nCN = localhost\n'
    + '[use]\nsubjectAltName = DNS:localhost\nbasicConstraints = critical, CA:TRUE\nextendedKeyUsage = serverAuth\n');
  execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-config', join(folder, 'settings'),
    '-keyout', key, '-out', certificate], { stdio: 'ignore' });
  const child = spawn(process.env.PYTHON ?? 'python3', [join(here, '../../launcher/ci/server.py'), certificate, key, log], { stdio: ['ignore', 'pipe', 'inherit'] });
  const port = await new Promise((resolve, reject) => {
    child.stdout.setEncoding('utf8').once('data', (text) => resolve(Number(text)));
    child.once('error', reject);
  });
  /** What has come since the last look. */
  const came = () => {
    const text = existsSync(log) ? readFileSync(log, 'latin1') : '';
    writeFileSync(log, '');
    return text;
  };
  const close = () => {
    child.kill();
    rmSync(folder, { recursive: true, force: true });
  };
  return { port, certificate, came, close };
}

const setCall = (page, { url, way = 'bearer', name = '', accepted = '', inside = true }) => page.run(`{
  const set = (id, value) => { const one = document.querySelector(id); one.value = value; one.dispatchEvent(new Event('change')); };
  set('#action-kind', 'call'); set('#call-url', ${JSON.stringify(url)}); set('#call-way', '${way}');
  set('#call-name', ${JSON.stringify(name)}); set('#call-accepted', '${accepted}'); set('#call-field', 'Password');
  document.querySelector('#call-private').checked = ${inside}; }`);

/** Change the only action, and wait until the server can ask again. */
async function changeCall({ page, connected }, call) {
  await page.press('[data-edit]');
  await page.until(`document.querySelector('#call-field option') !== null`);
  await setCall(page, call);
  await page.press('#action-save');
  await page.until(`document.querySelector('[data-action]') !== null`);
  await connected();
}

const shownCall = (page) => page.run(`({ exact: [...document.querySelectorAll('#asked dl .exact')].map((one) => one.innerText),
  way: document.querySelector('#asked [data-key]').dataset.key })`);

test('an API gets exactly the request of the card, once, and the key is nowhere else (WP-APP-21)', async () => {
  const server = await api();
  let all;
  try {
    all = await prepared('ru', browser, { API_CERTIFICATE: server.certificate });
    const { page, home, ask, until, appears, ran, close } = all;
    const secret = `${MARKER}-password`;
    const place = `localhost:${server.port}`;
    await changeCall(all, { url: `https://${place}/slow` });
    assert.equal(await ask(1), 'NOT_FOUND', 'the operation of the former action');
    await appears(2, 'api.call');
    const text = await page.text('#asked');
    for (const part of [`GET https://${place}/slow`, 'Пароль → заголовок Authorization: Bearer', 'любой от 200 до 299', 'Может быть частным',
      'Stage server', 'запрос с ключом сразу уйдёт']) assert.ok(text.includes(part), `${part}: ${text}`);
    assert.equal(server.came(), '', 'nothing before the answer');
    await page.press('#asked-yes');
    await page.until(`document.querySelector('#asked').textContent.includes('Выполняется')`);
    // The window answers while the server takes its time.
    assert.equal(await ask(2, 'api.call'), 'executing');
    const list = execFileSync('ps', ['-axww', '-o', 'args='], { encoding: 'utf8', maxBuffer: 1 << 26 });
    assert.match(list, /curl -q --config -/);
    assert.ok(!list.includes(secret));
    await until(2, 'succeeded');
    await page.until(`document.querySelector('#asked [data-ended=succeeded]') !== null`);
    assert.match(await page.text('#asked'), /Принято/);
    assert.equal(await ask(2, 'api.call'), 'succeeded');
    // Every line that went out. The key is the only thing that the card does not show.
    const [first, ...lines] = server.came().trim().split('\r\n');
    assert.equal(first, 'CONNECTION\nGET /slow HTTP/1.1');
    assert.deepEqual(lines.sort(), ['Accept: */*', `Authorization: Bearer ${secret}`, `Host: ${place}`, 'User-Agent: pepper-vault']);
    assert.deepEqual(await ran(), []);

    await page.press('#ended-close');
    await page.until(`document.querySelector('#journal li') !== null`);
    assert.match(await page.text('#journal'), /Принято/);
    const own = files(join(page.folder, 'data')).filter((file) => /access|servers|settings/.test(file.slice(page.folder.length)));
    assert.ok(own.length > 1, String(own));
    for (const file of [...own, ...files(home)]) assert.ok(!readFileSync(file).includes(secret), file);
    assert.ok(!(await page.run('document.documentElement.outerHTML')).includes(secret));
    assert.deepEqual(page.messages, []);
    await close();
    all = null;
  } finally {
    await all?.close();
    server.close();
  }
});

test('each way to pass a key is shown as it goes out, and each end has its words (WP-APP-21)', async () => {
  const server = await api();
  let all;
  try {
    all = await prepared('en', browser, { API_CERTIFICATE: server.certificate });
    const { page, status, appears, ends, close } = all;
    const secret = `${MARKER}-password`;
    const url = (path) => `https://localhost:${server.port}${path}`;
    let number = 0;
    /** The card, how it ended and what came to the server. */
    const go = async (call, state) => {
      await changeCall(all, call);
      number += 1;
      await appears(number, 'api.call');
      const card = await shownCall(page);
      const text = await page.text('#asked');
      await page.press('#asked-yes');
      const words = await ends(state);
      assert.equal(await status(number), state);
      await page.press('#ended-close');
      return { card, text, words, came: server.came() };
    };
    const header = await go({ url: url('/404'), way: 'header', name: 'X-Key', accepted: '200, 404' }, 'succeeded');
    assert.deepEqual(header.card, { exact: [`GET ${url('/404')}`, 'X-Key:'], way: 'header' });
    assert.match(header.text, /200, 404/);
    assert.ok(header.came.includes(`\r\nX-Key: ${secret}\r\n`), header.came);
    // The form shows the action as it is.
    await page.press('[data-edit]');
    await page.until(`document.querySelector('#call-field option') !== null`);
    const typed = await page.run(`['#action-kind', '#call-url', '#call-way', '#call-name', '#call-accepted', '#call-field'].map((id) => document.querySelector(id).value)`);
    assert.deepEqual(typed, ['call', url('/404'), 'header', 'X-Key', '200, 404', 'Password']);
    assert.deepEqual(await page.run(`['#for-call', '#for-program'].map((id) => document.querySelector(id).hidden)`), [false, true]);
    // What the launcher would refuse is refused here, in words, and the form stays.
    for (const [wrong, words] of [[{ url: 'http://localhost/' }, /full HTTPS address/], [{ url: url('/'), way: 'header', name: 'Host' }, /like Host/],
      [{ url: url('/'), accepted: '200, ok' }, /Check the statuses/], [{ url: url('/'), accepted: '302' }, /Check the statuses/]]) {
      await setCall(page, wrong);
      await page.press('#action-save');
      await page.until(`${words}.test(document.querySelector('#failure').textContent)`);
    }
    await page.press('#action-cancel');

    const basic = await go({ url: url('/cut/401'), way: 'basic', name: 'me' }, 'failed');
    assert.deepEqual(basic.card, { exact: [`GET ${url('/cut/401')}`, 'me', 'Authorization: Basic'], way: 'basic' });
    assert.ok(basic.came.includes(`Authorization: Basic ${Buffer.from(`me:${secret}`).toString('base64')}\r\n`), basic.came);
    assert.match(basic.words, /Rejected: the server answered/);

    const kept = await go({ url: url('/200'), inside: false }, 'failed');
    assert.match(kept.text, /On the public Internet only/);
    assert.match(kept.words, /The key was not sent/);
    assert.equal(kept.came, '');

    const broken = await go({ url: url('/broken') }, 'unknown');
    assert.match(broken.words, /No answer/);
    assert.equal(broken.came.match(/GET /g).length, 1);
    // Nobody asks again before the owner knows more.
    assert.equal(await all.ask(99, 'api.call'), 'BUSY');
    await page.until(`!document.querySelector('[data-settle=not]').matches('[data-waiting]')`);
    await page.press('[data-settle=not]');
    await page.until(`document.querySelector('#unsettled') === null`);
    assert.equal(await status(number), 'failed');
    assert.equal(server.came(), '');
    assert.deepEqual(page.messages, []);
    await close();
    all = null;
  } finally {
    await all?.close();
    server.close();
  }
});

test('the key of a call comes only from a field that the window hides (WP-APP-21 F-1, S-2)', async () => {
  const { page, status, appears, connected, close } = await prepared();
  const edit = async () => {
    await page.press('[data-edit]');
    await page.until(`document.querySelector('[data-field=Password]') !== null`);
  };
  const kind = (name) => page.run(`{ const kind = document.querySelector('#action-kind'); kind.value = '${name}'; kind.dispatchEvent(new Event('change')); }`);
  const environment = () => page.run(`[document.querySelector('#action-environment').value, document.querySelector('#action-environment').disabled]`);
  const offered = () => page.run(`[...document.querySelectorAll('#call-field option')].map((one) => one.value)`);
  try {
    await edit();
    // A look at the other kind of action changes nothing of this one.
    await page.run(`document.querySelector('#action-environment').value = 'dev'`);
    await kind('call');
    assert.deepEqual(await environment(), ['stage', true]);
    await kind('program');
    assert.deepEqual(await environment(), ['dev', false]);

    // The title, the user name, the address and the notes are in the open. A program may have them.
    assert.deepEqual(await offered(), ['Password']);
    assert.deepEqual(await page.run(`[...document.querySelectorAll('#action-chosen [data-field]')].map((one) => one.dataset.field).sort()`), ['Notes', 'Password', 'Title', 'URL', 'UserName']);
    assert.equal(await page.run(`document.querySelector('#call-no-field').hidden`), true);
    await page.press('#action-cancel');

    // Protected by another program: the notes can be a key then, a name of the entry still not.
    await page.run(`{ const invoke = window.__TAURI__.core.invoke; window.lacks = ''; window.__TAURI__.core.invoke = async (command, values) => {
      const answer = await invoke(command, values);
      if (values.request.op === 'entry') {
        for (const one of answer.ok.fields) one.secret ||= one.name !== 'URL';
        answer.ok.fields = answer.ok.fields.filter((one) => !window.lacks.includes(one.name));
      }
      if (values.request.op === 'agents_state' && window.exposed) for (const one of [...answer.ok.actions, ...answer.ok.waiting]) Object.assign(one, { exposed: true, entry: null });
      return answer; }; }`);
    await edit();
    assert.deepEqual((await offered()).sort(), ['Notes', 'Password']);
    await page.press('#action-cancel');
    await page.run(`window.lacks = 'Password Notes'`);
    await page.press('[data-edit]');
    await page.until(`document.querySelector('[data-field=Title]') !== null`);
    await kind('call');
    assert.deepEqual(await offered(), []);
    assert.match(await page.run(`document.querySelector('#call-no-field').innerText`), /^This entry has no hidden field\. Put the key into its password\.$/);
    await page.type('#call-url', 'https://api.example.com/');
    await page.press('#action-save');
    await page.until(`document.querySelector('#failure').textContent.includes('This field cannot hold the key')`);
    await page.press('#action-cancel');

    // An action that was written otherwise: the card says why, and there is nothing to allow.
    await page.run(`window.lacks = ''`);
    await edit();
    await setCall(page, { url: 'https://api.example.com/' });
    await page.press('#action-save');
    await page.until(`document.querySelector('[data-action]') !== null`);
    await connected();
    await page.run('window.exposed = true');
    await appears(1, 'api.call');
    const text = await page.text('#asked');
    assert.match(text, /The field with the key is shown in the open/);
    assert.ok(!text.includes('Stage server') && !text.includes(`${MARKER}-user`), text);
    assert.equal(await page.run(`document.querySelector('#asked-yes')`), null);
    await page.press('#asked-no');
    await page.until(`document.querySelector('#asked').textContent === ''`);
    assert.equal(await status(1), 'denied');
    assert.deepEqual(page.messages, []);
  } finally {
    await close();
  }
});

const tool = (program, ...words) => execFileSync(program, words, { encoding: 'utf8' }).trim();

/** The page with a server that is a real sshd of this account, and in place of the
    receiver tests/receiver.py. The server and the delivery are connected by the buttons
    of the window, and the owner has run the command that it shows. */
async function delivering(language) {
  const room = mkdtempSync(join(tmpdir(), 'pepper-vault-target-'));
  const path = (name) => join(room, name);
  mkdirSync(path('home/receiver'), { recursive: true });
  mkdirSync(path('bin'));
  writeFileSync(path('bin/sudo'), '#!/bin/sh\nexec "$@"\n', { mode: 0o755 });
  for (const key of ['host', 'login']) tool('ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', '', '-f', path(key));
  copyFileSync(path('host.pub'), path('home/receiver/host.pub'));
  const free = createServer();
  const port = await new Promise((resolve) => free.listen(0, '127.0.0.1', () => resolve(free.address().port)));
  await new Promise((resolve) => free.close(resolve));
  writeFileSync(path('sshd.conf'), `ListenAddress 127.0.0.1\nPort ${port}\nHostKey ${path('host')}\n`
    + `AuthorizedKeysFile ${path('login.pub')} ${path('home/receiver/authorized')}\nStrictModes no\nUsePAM no\nPidFile none\n`
    + `PasswordAuthentication no\nKbdInteractiveAuthentication no\nSetEnv HOME=${path('home')}\n`);
  writeFileSync(path('known'), `server ${readFileSync(path('host.pub'), 'utf8')}`);
  writeFileSync(path('ssh.conf'), `Host stand\nHostName 127.0.0.1\nPort ${port}\nHostKeyAlias server\nIdentityFile ${path('login')}\n`
    + `IdentitiesOnly yes\nIdentityAgent none\nUserKnownHostsFile ${path('known')}\nGlobalKnownHostsFile /dev/null\n`);
  const sshd = spawn('/usr/sbin/sshd', ['-D', '-e', '-f', path('sshd.conf')], { stdio: 'ignore' });
  const receiver = path('receiver.py');
  copyFileSync(join(here, 'receiver.py'), receiver);
  writeFileSync(`${receiver}.sha256`, `${createHash('sha256').update(readFileSync(receiver)).digest('hex')}  receiver.py\n`);
  const file = path('app.env');
  writeFileSync(file, 'KEEP=former\nOLD=former\n');
  const all = await openAgents(language, browser, { PATH: process.env.PATH, SSH_SETTINGS: path('ssh.conf'), RECEIVER: receiver }, path('home'));
  const { page } = all;
  const close = async () => {
    sshd.kill();
    await all.close();
    rmSync(room, { recursive: true, force: true });
  };
  const next = (what) => writeFileSync(path('home/receiver/next'), what);
  const calls = (name) => readFileSync(path('home/receiver/calls'), 'utf8').split('\n').filter((one) => one === name).length;
  try {
    await page.create();
    await page.add('App settings');
    for (const [name, value] of [['TOKEN', `${MARKER}-token`], ['KEEP', `${MARKER}-keep`]]) {
      await page.press('#setting');
      await page.type('#setting-name', name);
      await page.type('#setting-value', value);
      await page.press('#setting-yes');
      await page.until(`document.querySelector('[data-setting-remove=${name}]') !== null && !document.body.classList.contains('working')`);
    }
    await page.press('#agents-open');
    await page.press('#server-add');
    await page.type('#server-name', 'Test stand');
    await page.type('#server-address', 'stand');
    await page.type('#server-account', userInfo().username);
    await page.press('#server-save');
    await page.until(`document.querySelector('[data-install]')?.disabled === false`);
    await page.press('[data-install]');
    await page.until(`document.querySelector('[data-link=reached]') !== null`);
    await page.press('#target-add');
    await page.type('#target-name', 'app');
    await page.type('#target-service', 'demo');
    await page.type('#target-file', file);
    await page.press('#target-save');
    await page.until(`document.querySelector('[data-command]') !== null`);
    const command = await page.text('[data-command]');
    // What is typed stays while nothing changes there.
    await page.type('[data-line]', 'half a line');
    await new Promise((resolve) => setTimeout(resolve, 1500));
    assert.equal(await page.value('[data-line]'), 'half a line');
    await page.press('[data-connect]');
    await page.until(`document.querySelector('#failure p') !== null`);
    const printed = execFileSync('sh', ['-c', command], { input: 'yes\n', encoding: 'utf8', env: { HOME: path('home'), PATH: `${path('bin')}:${process.env.PATH}` } });
    await page.type('[data-line]', printed.trim().split('\n').at(-1));
    await page.press('[data-connect]');
    await page.until(`document.querySelector('[data-checked=fine]') !== null`);
    return { ...all, close, file, next, calls, room };
  } catch (error) {
    await close();
    throw error;
  }
}

/** A new action that delivers the settings of the only entry. */
async function deliverAction({ page, connected }, environment) {
  await page.press('#action-add');
  await page.until(`document.querySelector('#action-entry option') !== null`);
  await page.type('#action-project', 'demo');
  await page.type('#action-name', 'smoke');
  await page.run(`{ const entry = document.querySelector('#action-entry'); entry.selectedIndex = 0; entry.dispatchEvent(new Event('change'));
    const kind = document.querySelector('#action-kind'); kind.value = 'deploy'; kind.dispatchEvent(new Event('change'));
    document.querySelector('#action-environment').value = '${environment}'; }`);
  await page.until(`document.querySelector('#deploy-settings').textContent.includes('KEEP, TOKEN')`);
  assert.deepEqual(await page.run(`[...document.querySelector('#action-environment').options].map((one) => one.value)`), ['stage', 'prod']);
  await page.press('#action-save');
  await page.until(`document.querySelector('[data-action]') !== null`);
  await page.press('#agents-switch');
  await connected();
}

const planIs = (page, state) => page.until(`document.querySelector('#asked-plan')?.dataset.plan === '${state}'`);
const namesIn = (page, kind) => page.run(`[...document.querySelectorAll('[data-names=${kind}] li')].map((one) => one.textContent)`);

test('settings reach the file on the server as the card shows them, and no value is anywhere else (WP-APP-22)', async () => {
  const all = await delivering('ru');
  const { page, file, room, home, ask, until, appears, ran, ends, close } = all;
  try {
    await deliverAction(all, 'stage');
    await page.press('#agents-back');
    assert.equal(await ask(1), 'NOT_FOUND');
    await appears(2, 'deploy.env');
    await planIs(page, 'ready');
    const text = await page.text('#asked');
    for (const part of [ACTION, 'Test stand (127.0.0.1', 'цель app', file, 'demo', 'App settings', 'stage: проверочная среда', 'Новые: 1', 'Заменятся: 1',
      'Удалятся: 1', 'исчезнут', 'Сервис перезапускаете вы', 'Не проверено']) assert.ok(text.includes(part), `${part}: ${text}`);
    assert.deepEqual([await namesIn(page, 'added'), await namesIn(page, 'overwritten'), await namesIn(page, 'removed')], [['TOKEN'], ['KEEP'], ['OLD']]);
    assert.ok(await page.run(`document.querySelector('[data-names=removed]').closest('.note') !== null`));
    assert.equal(readFileSync(file, 'utf8'), 'KEEP=former\nOLD=former\n');
    await page.press('#asked-yes');
    await until(2, 'succeeded');
    assert.match(await ends('succeeded'), /Перезапустите сервис/);
    assert.match(await page.text('[data-restore=app]'), /в течение суток. Команда на сервере «Test stand»: sudo pepper-vault-receiver restore app$/);
    assert.equal(readFileSync(file, 'utf8'), `KEEP=${MARKER}-keep\nTOKEN=${MARKER}-token\n`);
    assert.equal(await ask(2, 'deploy.env'), 'succeeded');
    assert.equal(all.calls('apply'), 1);
    assert.deepEqual(await ran(), []);
    await page.press('#ended-close');
    await page.press('#agents-open');
    await page.until(`document.querySelector('#journal li') !== null`);
    assert.match(await page.text('#journal'), /Переданы поля: KEEP, TOKEN/);

    const data = join(page.folder, 'data');
    const kept = files(data).filter((one) => /access|servers|targets/.test(one.slice(data.length)));
    const key = kept.find((one) => one.endsWith('/key'));
    assert.equal(statSync(key).mode & 0o777, 0o600);
    const secret = readFileSync(key, 'utf8').split('\n')[3];
    const html = await page.run('document.documentElement.outerHTML');
    for (const value of [`${MARKER}-token`, `${MARKER}-keep`, secret]) {
      assert.ok(!html.includes(value));
      for (const one of [...kept.filter((one) => one !== key), ...files(home), ...files(room)]) {
        if (one !== file) assert.ok(!readFileSync(one).includes(value), one);
      }
    }
    assert.deepEqual(page.messages, []);
    for (const url of page.requests) assert.ok(url.startsWith(`${page.address}/`), url);
  } finally {
    await close();
  }
});

test('only the delivery that a restore would undo names the command, while the card stays open (RB-267)', async () => {
  const all = await delivering('en');
  const { page, next, until, appears, close } = all;
  /** Each end on the card, and whether it has the command. */
  const told = () => page.run(`[...document.querySelectorAll('#asked [data-ended]')].map((one) => [one.dataset.ended, one.querySelector('[data-restore=app]') !== null])`);
  const deliver = async (number, state) => {
    await appears(number, 'deploy.env');
    await planIs(page, 'ready');
    await page.press('#asked-yes');
    await until(number, state);
    await page.until(`document.querySelectorAll('#asked [data-ended]').length === ${number}`);
  };
  try {
    await deliverAction(all, 'stage');
    await deliver(1, 'succeeded');
    assert.deepEqual(await told(), [['succeeded', true]]);
    await deliver(2, 'succeeded');
    assert.deepEqual(await told(), [['succeeded', false], ['succeeded', true]]);
    next('cut');
    await deliver(3, 'unknown');
    assert.deepEqual(await told(), [['succeeded', false], ['succeeded', false], ['unknown', false]]);
    assert.deepEqual(page.messages, []);
  } finally {
    await close();
  }
});

test('the form of an action names exactly the settings that are sent (RB-268)', async () => {
  for (const [url, names] of [['', 'TOKEN'], ['https://example.com', 'TOKEN, URL']]) {
    const { page, close } = await openAgents('en', browser);
    try {
      // Another program has protected the address, so the page does not get its value.
      await page.foreign([['Title', 'App settings', false], ['TOKEN', `${MARKER}-token`, true], ['URL', url, true]]);
      await page.press('#agents-open');
      await page.press('#action-add');
      await page.until(`document.querySelector('#action-entry option') !== null`);
      await page.run(`{ const entry = document.querySelector('#action-entry'); entry.selectedIndex = 0; entry.dispatchEvent(new Event('change')); }`);
      await page.until(`document.querySelector('#deploy-settings').textContent !== ''`);
      assert.equal(await page.run(`document.querySelector('#deploy-settings').textContent`), `These settings are sent: ${names}`);
      assert.equal(await page.run(`document.querySelector('#deploy-url').hidden`), url === '');
      assert.deepEqual(page.messages, []);
    } finally {
      await close();
    }
  }
});

test('a setting that another program had in the open is hidden once it is replaced here (F-1)', async () => {
  const page = await open('en', []);
  try {
    await page.foreign([['Title', 'App settings', false], ['TOKEN', 'in-the-open', false]]);
    assert.match(await page.text('#card'), /in-the-open/);
    await page.press('#setting');
    await page.type('#setting-name', 'TOKEN');
    await page.type('#setting-value', `${MARKER}-token`);
    await page.press('#setting-yes');
    await page.until(`document.getElementById('status').textContent === 'Saved'`);
    const html = await page.run('document.documentElement.outerHTML');
    assert.ok(!html.includes(`${MARKER}-token`));
    assert.ok(!html.includes('in-the-open'));
    assert.deepEqual(page.messages, []);
  } finally {
    await page.close();
  }
});

test('without a plan nothing can be allowed, and an unknown delivery is found out by a button (WP-APP-22)', async () => {
  const all = await delivering('en');
  const { page, file, room, next, ask, until, appears, ends, close } = all;
  const own = (name) => join(room, 'home/receiver', name);
  try {
    await deliverAction(all, 'prod');
    writeFileSync(own('gone'), '');
    await appears(1, 'deploy.env', 'prod');
    await planIs(page, 'failed');
    assert.ok(await page.run(`document.querySelector('#asked [data-environment=prod].note') !== null`));
    assert.match(await page.text('#asked-plan'), /does not have this target/);
    assert.ok(await page.run(`document.querySelector('#asked-yes').disabled`));
    rmSync(own('gone'));
    writeFileSync(own('slow'), '');
    await page.press('#asked-retry');
    await planIs(page, 'asking');
    assert.ok(await page.run(`document.querySelector('#asked-yes').disabled`));
    rmSync(own('slow'));
    await planIs(page, 'ready');
    // The plan has come under the pointer: the yes takes a moment as in a new request.
    assert.ok(await page.run(`document.querySelector('#asked-yes').matches('[data-waiting]')`));
    await page.ask('/test/later', 240);
    await planIs(page, 'stale');
    assert.ok(await page.run(`document.querySelector('#asked-yes').disabled`));
    await page.press('#asked-retry');
    await planIs(page, 'ready');

    next('cut');
    await page.press('#asked-yes');
    await until(1, 'unknown');
    assert.match(await ends('unknown'), /the result is not known/);
    await page.press('#ended-close');
    assert.equal(await page.run(`document.querySelector('[data-settle]')`), null);
    assert.equal(await ask(2, 'deploy.env', 'prod'), 'BUSY');
    await page.press('[data-find-out]');
    assert.match(await ends('succeeded'), /Restart the service/);
    assert.match(await page.text('[data-restore=app]'), /within a day. The command on the server “Test stand”: sudo pepper-vault-receiver restore app$/);
    await until(1, 'succeeded');
    assert.equal(readFileSync(file, 'utf8'), `KEEP=${MARKER}-keep\nTOKEN=${MARKER}-token\n`);
    assert.equal(all.calls('apply'), 1);
    await page.press('#ended-close');

    // Nobody can tell, so the owner decides.
    next('never');
    await appears(3, 'deploy.env', 'prod');
    await planIs(page, 'ready');
    assert.deepEqual([await namesIn(page, 'added'), await namesIn(page, 'overwritten')], [[], ['KEEP', 'TOKEN']]);
    await page.press('#asked-yes');
    await until(3, 'unknown');
    await page.until(`document.querySelector('[data-find-out]') !== null`);
    await page.press('[data-find-out]');
    await page.until(`document.querySelector('[data-check-said]') !== null`);
    assert.match(await page.text('[data-check-said]'), /can still arrive/);
    await page.until(`!document.querySelector('[data-settle=not]').matches('[data-waiting]')`);
    await page.press('[data-settle=not]');
    await until(3, 'failed');

    // A setting is taken away, and one that fits no server is named.
    await page.press('#agents-back');
    await page.press('[data-setting-remove=TOKEN]');
    await page.press('#setting_remove-yes');
    await page.until(`document.querySelector('[data-setting-remove=TOKEN]') === null && !document.body.classList.contains('working')`);
    await page.press('#setting');
    await page.type('#setting-name', 'KEEP');
    await page.type('#setting-value', 'two words');
    await page.press('#setting-yes');
    await page.until(`document.getElementById('status').textContent === 'Saved'`);
    await page.press('#agents-open');
    await page.press('[data-edit]');
    await page.until(`document.querySelector('#deploy-settings').textContent.endsWith(': KEEP')`);
    await page.press('#action-save');
    await page.until(`document.querySelector('#failure p') !== null`);
    const failure = await page.text('#failure');
    assert.match(failure, /value of the field KEEP cannot be used/);
    assert.ok(!failure.includes('two words'));

    // The address of the entry goes out as URL, so the form and a refusal say which field that is.
    const noted = () => page.run(`!document.querySelector('#deploy-url').hidden`);
    assert.equal(await noted(), false);
    await page.press('#action-cancel');
    await page.press('#agents-back');
    await page.press('#setting');
    await page.type('#setting-name', 'KEEP');
    await page.type('#setting-value', 'fine');
    await page.press('#setting-yes');
    await page.until(`document.querySelector('#setting-yes') === null && !document.body.classList.contains('working')`);
    await page.press('#edit');
    await page.type('#URL', 'https://example.com/?a b');
    await page.press('#save');
    await page.until(`document.querySelector('#edit') !== null && !document.body.classList.contains('working')`);
    await page.press('#agents-open');
    await page.press('[data-edit]');
    await page.until(`document.querySelector('#deploy-settings').textContent.endsWith(': KEEP, URL')`);
    assert.equal(await noted(), true);
    assert.match(await page.text('#deploy-url'), /field “Address” of this entry/);
    await page.press('#action-save');
    await page.until(`document.querySelector('#failure p')?.textContent.includes('the field URL (“Address”) cannot be used') === true`);
    assert.deepEqual(page.messages, []);
  } finally {
    await close();
  }
});

test('where actions are off, the section says so and offers nothing', async () => {
  const page = await open('ru');
  try {
    await page.run(`{ const invoke = window.__TAURI__.core.invoke;
      window.__TAURI__.core.invoke = async (command, values) => (values.request.op.startsWith('agents_') ? { ok: { here: false } } : invoke(command, values)); }`);
    // The page is still asking for it right after the start.
    await page.until(`document.querySelector('#agents-open') !== null`);
    await page.press('#agents-open');
    await page.until(`document.querySelector('#agents-not-here') !== null`);
    assert.match(await page.text('#agents'), /На Windows действия агентов выключены/);
    assert.equal(await page.run(`document.querySelectorAll('#agents button').length`), 1);
    await page.press('#agents-back');
    await page.create();
  } finally {
    await page.close();
  }
});

/** The screen of the backups and the phrase, by its own buttons. */
const safety = (page) => {
  const said = (selector) => page.until(`document.querySelector('${selector}') !== null && !document.body.classList.contains('working')`);
  return {
    said,
    open: async () => {
      await page.press('#safety');
      await page.at('safety');
    },
    save: async (selector = '#backup-save') => {
      await page.press(selector);
      await said('#backup-made');
    },
    check: async (phrase) => {
      await page.press('#check-pick');
      // The answer of the dialog leads to the phrase.
      await page.until(`document.activeElement.id === 'check-phrase' && document.querySelector('#check-found') === null`);
      await page.type('#check-phrase', phrase);
      await page.press('#check-form [type=submit]');
      await said('#check-found');
      return page.run(`document.querySelector('#check-found').dataset.found`);
    },
    change: async (former, phrase, again = phrase) => {
      await page.type('#phrase-now', former);
      await page.type('#phrase-next', phrase);
      await page.type('#phrase-again', again);
      await page.press('#change-form [type=submit]');
    },
    unlock: async (phrase) => {
      await page.at('locked');
      await page.type('#phrase', phrase);
      await page.press('form [type=submit]');
    },
    failed: (text) => page.until(`document.getElementById('failure').textContent.includes(${JSON.stringify(text)}) && !document.body.classList.contains('working')`),
  };
};

test('a copy is made and checked, and the new phrase brings a new copy', async () => {
  const page = await open('en');
  const { open: openScreen, save, check, change, unlock, failed, said } = safety(page);
  /** Neither the page nor an input nor a file has a phrase. The stand-in codec keeps
      its own in the open, so this looks at the files of the program only. */
  const inputs = `[...document.querySelectorAll('input')].map((one) => one.value).join('')`;
  const nowhere = async () => {
    const seen = await page.run(`document.documentElement.outerHTML + [...document.querySelectorAll('input')].map((one) => one.value)`);
    for (const phrase of [PHRASE, NEXT, 'not the phrase']) {
      assert.ok(!seen.includes(phrase), phrase);
      for (const name of filesIn(page.folder)) {
        if (!name.includes('.kdbx')) assert.ok(!readFileSync(join(page.folder, name)).includes(phrase), name);
      }
    }
  };
  try {
    await page.create();
    await page.add('Mail');
    assert.match(await page.text('#due'), /has no backup yet/);
    // The reminder makes the copy at once.
    await page.press('#due-save');
    await said('#backup-made');
    const [first] = readdirSync(join(page.folder, 'copies'));
    const made = await page.text('#backup-made');
    assert.match(made, /opened and checked/);
    assert.ok(made.includes(`File: ${first}`) && made.includes('Time: '), made);
    assert.equal(await page.run('document.activeElement.id'), 'backup-made');
    assert.equal(await check(PHRASE), 'same');
    assert.equal(await check('not the phrase'), 'wrong');
    await nowhere();
    await page.press('#back');
    await page.at('open');
    await page.until(`document.querySelector('#entries p') === null`);
    assert.equal(await page.run(`document.querySelector('#reminders')`), null);
    await page.add('Shop');
    await openScreen();
    assert.match(await page.text('#backup-last'), /has changed since/);
    assert.equal(await check(PHRASE), 'differs');
    assert.match(await page.text('#check-found'), /Only in the database: 1\. Only in the copy: 0\. Entries that differ: 0\./);

    // What the owner has to know comes before the change.
    const about = await page.text('#change-about');
    for (const part of ['On the phone, enter the new phrase', 'Each opens with the phrase that it was made with', 'Save a new copy']) assert.ok(about.includes(part), part);
    await change(PHRASE, NEXT, `${NEXT}!`);
    await page.until(`document.getElementById('status').textContent.startsWith('The two new phrases differ')`);
    // Before anything else is typed over them.
    await nowhere();
    assert.equal(await page.run(inputs), '');
    assert.equal(await page.run('document.activeElement.id'), 'phrase-now');
    await change('not the phrase', NEXT);
    await failed('The present phrase is wrong. Nothing has changed, and the former phrase opens the database.');
    await nowhere();
    await change(PHRASE, PHRASE);
    await failed('The new phrase is the present one');
    await change(PHRASE, 'short');
    await failed('8');
    await change(PHRASE, NEXT);
    await said('#changed');
    assert.match(await page.text('#changed'), /Only the new one opens the database now\. Save a copy/);
    assert.match(await page.text('#backup-due'), /no backup since the phrase was changed/);
    await nowhere();
    // The offer can wait, and the program reminds of it.
    await page.press('#back');
    await page.at('open');
    assert.match(await page.text('#due'), /no backup since the phrase was changed/);
    await openScreen();
    await save();
    assert.equal(readdirSync(join(page.folder, 'copies')).length, 2);
    assert.equal(await check(NEXT), 'same');
    await page.press('#lock');
    await unlock(PHRASE);
    await failed('phrase');
    await page.at('locked');
    await unlock(NEXT);
    await page.at('open');
    assert.equal(await page.run(`document.querySelector('#reminders')`), null);
    // A week later it is time again.
    await page.ask('/test/later', 8 * 24 * 3600);
    await unlock(NEXT);
    await page.at('open');
    assert.match(await page.text('#due'), /more than a week old/);
    await nowhere();
  } finally {
    await page.close();
  }
});

test('a copy or a change of the phrase that fails is told as it is', async () => {
  const page = await open('en');
  const { open: openScreen, save, check, change, failed, said } = safety(page);
  const copies = join(page.folder, 'copies');
  /** The answer of the program to the next such request. */
  const answers = (op, failure) => page.run(`{ const invoke = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = async (command, values) => {
      if (values.request.op !== '${op}') return invoke(command, values);
      window.__TAURI__.core.invoke = invoke;
      return { failure: ${JSON.stringify({ saved: 'no', detail: '', ...failure })} };
    }; }`);
  const failure = () => page.text('#failure');
  try {
    await page.create();
    await page.add('Mail');
    await openScreen();
    await save();
    // No word of the copy before stands next to the failure.
    rmSync(copies, { recursive: true });
    await page.press('#backup-save');
    await failed('The folder for copies is not there, so no copy was made');
    assert.equal(await page.run(`document.querySelector('#backup-made')`), null);
    mkdirSync(copies);
    await save();
    await answers('back_up', { code: 'backup_left', left: 'demo left.kdbx' });
    await page.press('#backup-save');
    await failed('The file “demo left.kdbx” may be left in the folder. It was not checked and does not count as a copy');
    assert.equal(await page.run(`document.querySelector('#backup-made')`), null);
    assert.doesNotMatch(await failure(), /opened and checked/);

    // The same file once more, and now it is gone: no word of the check before.
    const [name] = readdirSync(copies);
    const again = async (phrase) => {
      await page.type('#check-phrase', phrase);
      await page.press('#check-form [type=submit]');
    };
    assert.equal(await check(PHRASE), 'same');
    renameSync(join(copies, name), join(page.folder, 'away.kdbx'));
    await again(PHRASE);
    await failed('The file of the copy cannot be read');
    assert.equal(await page.run(`document.querySelector('#check-found')`), null);
    renameSync(join(page.folder, 'away.kdbx'), join(copies, name));
    await again(PHRASE);
    await page.until(`document.querySelector('#check-found')?.dataset.found === 'same'`);
    // Another action leaves nothing of it either.
    await change('not the phrase', NEXT);
    await failed('The present phrase is wrong');
    assert.equal(await page.run(`document.querySelector('#check-found')`), null);

    // A damaged copy, and one that is gone.
    writeFileSync(join(copies, name), readFileSync(join(copies, name)).subarray(0, 40));
    assert.equal(await check(PHRASE), 'damaged');
    assert.match(await page.text('#check-found'), /is no use as a copy/);
    await page.press('#check-pick');
    await page.until(`document.activeElement.id === 'check-phrase' && document.querySelector('#check-found') === null`);
    rmSync(join(copies, name));
    await page.type('#check-phrase', PHRASE);
    await page.press('#check-form [type=submit]');
    await failed('The file of the copy cannot be read');
    assert.equal(await page.value('#check-phrase'), '');

    for (const [opens, text] of [['former', 'The phrase was not changed: the former one opens the database file.'],
      ['new', 'The new phrase opens the database file already, and the former one does not.'],
      ['unknown', 'Remember both and try the new one first.']]) {
      await answers('change_phrase', { code: 'write_failed', opens });
      await change(PHRASE, NEXT);
      await failed(text);
      assert.equal(await page.run(`document.querySelector('#changed')`), null);
      assert.equal(await page.run(`[...document.querySelectorAll('input')].map((one) => one.value).join('')`), '');
    }

    // A second change that is refused does not stand next to the success of the first.
    const gone = async () => assert.equal(await page.run(`document.querySelector('#changed')`), null);
    await change(PHRASE, NEXT);
    await said('#changed');
    await change(PHRASE, 'third phrase 5591');
    await failed('The present phrase is wrong');
    await gone();
    await change(NEXT, PHRASE);
    await said('#changed');
    await change(PHRASE, NEXT, 'another one');
    await page.until(`document.getElementById('status').textContent.startsWith('The two new phrases differ')`);
    await gone();
  } finally {
    await page.close();
  }
});

test('a change of the phone under the former phrase is a question and is not lost', async () => {
  const page = await open('en');
  const { open: openScreen, change, unlock, failed, said } = safety(page);
  const file = join(page.folder, 'base/demo.kdbx');
  try {
    await page.create();
    await page.add('Example shop');
    const former = readFileSync(file);
    await openScreen();
    await change(PHRASE, NEXT);
    await said('#changed');
    await page.press('#lock');
    await page.at('locked');
    // The phone has not heard of the new phrase.
    writeFileSync(file, former);
    assert.equal(await page.ask('/test/event', 'phone'), null);
    await unlock(NEXT);
    await page.at('blocked');
    await said('#other-phrase');
    const text = await page.text('#screen');
    assert.match(text, /The file is sound, but it was saved with another phrase/);
    assert.match(text, /one of two: the new one or the former one/);
    assert.equal(await page.run(`document.querySelector('#phrase-later')`), null);
    assert.doesNotMatch(text, /damaged/i);
    await page.type('#other-phrase #phrase', 'not the phrase');
    await page.press('#other-phrase [type=submit]');
    await failed('phrase');
    assert.equal(await page.value('#other-phrase #phrase'), '');
    await page.type('#other-phrase #phrase', PHRASE);
    await page.press('#other-phrase [type=submit]');
    await said('#accept-yes, [data-whole="0"]');
    assert.match(await page.text('#phrases'), /different phrases/);
    await page.press('[data-item] [data-show]');
    await page.until(`document.querySelector('[data-item]').textContent.includes('phone-user')`);
    await page.takeFile();
    await page.at('open');
    await page.until(`document.querySelector('#entries').textContent.includes('phone-user')`);
    // The file opens with the former phrase again, and the program says so.
    assert.match(await page.text('#returned'), /opens with another phrase now/);
    await page.press('#returned-change');
    await page.at('safety');
    assert.equal(await page.run('document.activeElement.id'), 'phrase-now');
    await change(PHRASE, NEXT);
    await said('#changed');
    await page.press('#back');
    await page.at('open');
    assert.equal(await page.run(`document.querySelector('#returned')`), null);
    await page.press('#lock');
    await unlock(NEXT);
    await page.at('open');
    await page.until(`document.querySelector('#entries').textContent.includes('phone-user')`);
  } finally {
    await page.close();
  }
});

test('a copy of the phone under the former phrase waits for its phrase', async () => {
  const page = await open('en');
  const { open: openScreen, change, unlock, said } = safety(page);
  const copy = join(page.folder, 'base/demo (1).kdbx');
  const moved = join(page.folder, 'moved.kdbx');
  const none = (selector) => page.run(`document.querySelector('${selector}') === null`);
  try {
    await page.create();
    await page.add('Example shop');
    const phone = JSON.parse(readFileSync(join(page.folder, 'base/demo.kdbx'), 'utf8'));
    phone.database.entries[0].fields.find((one) => one.name === 'Title').value = 'Shop of the phone';
    await openScreen();
    await change(PHRASE, NEXT);
    await said('#changed');
    await page.press('#lock');
    await page.at('locked');
    writeFileSync(copy, JSON.stringify(phone));
    await unlock(NEXT);
    await page.at('blocked');
    await said('#other-phrase');
    // As long as the question is open, nothing advises to move the file.
    const text = await page.text('#screen');
    assert.match(text, /demo \(1\)\.kdbx.*one of two: the new one or the former one/);
    assert.match(text, /has already kept this version among the copies on this computer/);
    assert.doesNotMatch(text, /[Mm]ove it|Check again|restore/);
    assert.ok(await none('#copies') && await none('#copies-again') && await none('#versions-about'));

    // Not now: only then the copy has to go, and the database opens without it.
    await page.press('#phrase-later');
    await said('#copies-again');
    assert.ok(await none('#other-phrase'));
    assert.match(await page.text('#screen'), /has kept that version and asks for its phrase again/);
    renameSync(copy, moved);
    await page.press('#copies-again');
    await page.at('open');
    await page.press('#lock');

    // The next opening asks again, though the file is gone.
    await unlock(NEXT);
    await page.at('blocked');
    await said('#other-phrase');
    await page.press('#phrase-later');
    await page.at('open');
    await page.until(`document.getElementById('status').textContent.includes('asks about the other version the next time')`);
    await page.press('#lock');
    await unlock(NEXT);
    await page.at('blocked');
    await said('#other-phrase');
    await page.type('#other-phrase #phrase', PHRASE);
    await page.press('#other-phrase [type=submit]');
    await said('#accept-yes, [data-whole="0"]');
    assert.match(await page.text('#screen'), /Example shop|Shop of the phone/);
  } finally {
    await page.close();
  }
});

test('the way to a new computer names the button as it is', () => {
  const [ru, en] = all.open_file;
  assert.ok(all.elsewhere_open[0].includes(`«${ru}»`) && all.elsewhere_open[1].includes(en));
  assert.ok(read('../README.ru.md').includes(`Нажмите «${ru}» и выберите этот файл`));
  assert.ok(read('../README.md').replaceAll(/\s+/g, ' ').includes(`On another computer ${en} takes it`));
});

test('every text is there in both languages, and every failure has one', () => {
  // A second text of the same name would take the place of the first in silence.
  const names = [...read('../page/texts.js').matchAll(/^( {2,4}\w+): \[/gm)].map((match) => match[1]);
  assert.deepEqual(names.filter((name, at) => names.indexOf(name) !== at), []);
  const { failure, reason, ...texts } = all;
  const holes = (text) => [...new Set(text.match(/\{\w+\}/g))].sort();
  for (const [key, pair] of [...Object.entries(texts), ...Object.entries(failure)]) {
    assert.equal(pair.length, 2, key);
    assert.ok(pair.every((text) => text.trim()), key);
    assert.deepEqual(holes(pair[0]), holes(pair[1]), key);
  }
  const codes = [...read('../logic/src/failure.rs').matchAll(/^ {4}\w+ = "(\w+)",$/gm)].map((match) => match[1]);
  assert.ok(codes.length > 25);
  assert.deepEqual(Object.keys(failure).filter((code) => code !== 'lost').sort(), codes.sort());
  // The words for a delivery are made of parts: the page has a text for each of them.
  const delivered = read('../logic/src/agents/works/deliveries.rs').split('words! {')[1].split('\n}\n')[0];
  const why = [...delivered.matchAll(/=> "(\w+)"/g)].map((match) => match[1]);
  assert.ok(why.length > 15);
  assert.deepEqual(Object.keys(texts).filter((key) => key.startsWith('why_') && key !== 'why_value_named').sort(), why.map((word) => `why_${word}`).sort());
  // The reasons are those that the journal can hold.
  const source = read('../../core/access/src/controller.rs') + read('../../core/access/src/registry.rs');
  for (const [text, pair] of Object.entries(reason)) {
    assert.ok(source.includes(`"${text}"`), text);
    assert.equal(pair.filter(Boolean).length % 2, 0, text);
  }
  const words = (name) => [...read('../logic/src/agents/works.rs').split(`fn ${name}(`)[1].split('\n}\n')[0].matchAll(/"(\w+)"/g)].map((match) => match[1]);
  for (const word of words('trouble')) assert.ok(`trouble_${word}` in texts, word);
  for (const word of [...words('link'), 'off', 'reached']) assert.ok(`link_${word}` in texts, word);
  for (const [, word] of read('../../core/access/src/wire.rs').split('impl State')[1].matchAll(/=> "(\w+)"/g)) assert.ok(`state_${word}` in texts, word);
  for (const name of ['agents.js', 'app.js', 'backup.js', 'choose.js', 'import.js', 'update.js']) {
    const keys = [...read(`../page/${name}`).matchAll(/\bt\('(\w+)'/g)];
    assert.ok(keys.length > 20, name);
    for (const [, key] of keys) assert.ok(key in texts, key);
  }
  const environments = [...read('../logic/src/importing.rs').matchAll(/^ {4}\("(\w+)", Environment::/gm)].map((match) => match[1]);
  assert.ok(environments.length > 5);
  for (const code of environments) assert.ok(`environment_${code}` in texts, code);
  assert.equal(Object.keys(texts).filter((key) => key.startsWith('environment_')).length, environments.length + 1);
});

test('the page has no way to the network, to files or to markup', () => {
  assert.deepEqual(readdirSync(join(here, '../page')).sort(), ['agents.js', 'app.js', 'backup.js', 'choose.js', 'import.js', 'index.html', 'style.css', 'texts.js', 'update.js']);
  for (const name of ['agents.js', 'app.js', 'backup.js', 'choose.js', 'import.js', 'texts.js', 'update.js', 'index.html', 'style.css']) {
    const text = read(`../page/${name}`);
    assert.doesNotMatch(text, /https?:|fetch\(|XMLHttpRequest|WebSocket|EventSource|sendBeacon|url\(|import\(/, name);
    assert.doesNotMatch(text, /innerHTML|insertAdjacentHTML|document\.write|\beval\b|localStorage|sessionStorage|indexedDB|console\./, name);
  }
});
});
