// The page in Chromium over the development server. Needs only Node and a
// Chromium or Chrome: set CHROME to its path.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { all } from '../page/texts.js';

const here = import.meta.dirname;
const read = (path) => readFileSync(join(here, path), 'utf8');
const MARKER = 'synthetic-marker-7319';
const PHRASE = 'invented phrase 7319';
let browser;

const chrome = process.env.CHROME || ['google-chrome', 'chromium', 'chromium-browser'].find((name) => {
  try {
    return execFileSync('which', [name], { stdio: ['ignore', 'pipe', 'ignore'] });
  } catch {
    return false;
  }
});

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

/** A server with an empty folder, and the page on it. */
async function open(language = 'ru') {
  const folder = mkdtempSync(join(tmpdir(), 'pepper-vault-page-'));
  const binary = process.env.DEV_SERVER ?? join(here, '../target/debug/pepper-vault-desktop-dev');
  const server = spawn(binary, [folder], { stdio: ['ignore', 'pipe', 'inherit'] });
  const address = await new Promise((resolve, reject) => {
    server.stdout.setEncoding('utf8').once('data', (text) => resolve(text.trim()));
    server.once('error', reject);
  });
  const ask = async (path, body) => (await fetch(address + path, { method: 'POST', body: JSON.stringify(body ?? null) })).json();
  await ask('/call', { op: 'language', language });
  const { targetId } = await browser.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await browser.send('Target.attachToTarget', { targetId, flatten: true });
  const send = (method, params) => browser.send(method, params, sessionId);
  const page = { folder, address, ask, send, requests: [], messages: [], heap: '' };
  browser.listeners.push((message) => {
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
  page.press = (selector) => page.run(`document.querySelector(${JSON.stringify(selector)}).click()`);
  page.type = (selector, text) => page.run(`{ const input = document.querySelector(${JSON.stringify(selector)});
    input.value = ${JSON.stringify(text)}; input.dispatchEvent(new Event('input', { bubbles: true })); }`);
  page.key = async (key, code, modifiers = 0) => {
    const params = { key, code, modifiers, windowsVirtualKeyCode: { Tab: 9, Enter: 13, Escape: 27, ArrowDown: 40 }[key] ?? 0 };
    if (key === 'Enter') params.text = '\r';
    await send('Input.dispatchKeyEvent', { type: 'keyDown', ...params });
    await send('Input.dispatchKeyEvent', { type: 'keyUp', ...params });
  };
  page.at = (session) => page.until(`document.getElementById('screen').className === '${session}'
    && !document.body.classList.contains('working')`);
  page.create = async () => {
    await page.at('start');
    await page.press('.actions .primary');
    await page.at('new');
    await page.type('#phrase', PHRASE);
    await page.type('#again', PHRASE);
    await page.press('form [type=submit]');
    await page.at('open');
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
  page.close = async () => {
    await browser.send('Target.closeTarget', { targetId });
    server.kill();
    rmSync(folder, { recursive: true, force: true });
  };
  for (const domain of ['Network', 'Runtime', 'Log', 'Page']) await send(`${domain}.enable`);
  await send('Page.navigate', { url: address });
  await page.until(`document.querySelector('#preview strong') !== null`);
  return page;
}

// Each test has its own server and page, so they run at the same time.
describe('the page', { concurrency: true }, () => {
before(() => {
  assert.ok(chrome, 'no Chromium found: set CHROME');
  const profile = mkdtempSync(join(tmpdir(), 'pepper-vault-chrome-'));
  browser = { ...connect(profile), profile };
});

after(async () => {
  const ended = new Promise((resolve) => browser.process.once('exit', resolve));
  await browser.send('Browser.close').catch(() => {});
  await ended;
  rmSync(browser.profile, { recursive: true, force: true, maxRetries: 5 });
});

test('the whole path of the owner, without a request to anywhere else', async () => {
  const page = await open();
  try {
    const report = await page.run(`${read('walk.js')}\nwalk()`);
    assert.equal(report.failed, null, JSON.stringify(report));
    for (const url of page.requests) assert.ok(url.startsWith(`${page.address}/`), url);
    // A refusal of the policy or an error of the script would be here.
    assert.deepEqual(page.messages, []);
    await page.run(`fetch('https://example.com/').catch(() => 0)`);
    assert.ok(page.messages.some((text) => text.includes('Content Security Policy')), 'the policy lets requests out');
  } finally {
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
    const { writeFileSync } = await import('node:fs');
    writeFileSync(file, theirs);
    await page.press('#edit');
    await page.type('#Password', 'own value');
    await page.press('#save');
    await page.at('blocked');
    await page.until(`document.querySelector('[data-version=version_disk]') !== null`);
    assert.equal(read(file), theirs);
    assert.match(await page.run(`document.getElementById('failure').textContent`), /^The change was not saved\./);
    await page.press('[data-version=version_disk]');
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
    const unnamed = await page.run(`[...document.querySelectorAll('input, button, textarea')]
      .filter((one) => !(one.labels?.length || one.textContent || one.ariaLabel)).length`);
    assert.equal(unnamed, 0);
  } finally {
    await page.close();
  }
});

test('every text is there in both languages, and every failure has one', () => {
  const { failure, ...texts } = all;
  const holes = (text) => [...new Set(text.match(/\{\w+\}/g))].sort();
  for (const [key, pair] of [...Object.entries(texts), ...Object.entries(failure)]) {
    assert.equal(pair.length, 2, key);
    assert.ok(pair.every((text) => text.trim()), key);
    assert.deepEqual(holes(pair[0]), holes(pair[1]), key);
  }
  const codes = [...read('../logic/src/failure.rs').matchAll(/^ {4}\w+ = "(\w+)",$/gm)].map((match) => match[1]);
  assert.ok(codes.length > 25);
  assert.deepEqual(Object.keys(failure).filter((code) => code !== 'lost').sort(), codes.sort());
  const script = read('../page/app.js');
  for (const [, key] of script.matchAll(/\bt\('(\w+)'/g)) assert.ok(key in texts, key);
});

test('the page has no way to the network, to files or to markup', () => {
  assert.deepEqual(readdirSync(join(here, '../page')).sort(), ['app.js', 'index.html', 'style.css', 'texts.js']);
  for (const name of ['app.js', 'texts.js', 'index.html', 'style.css']) {
    const text = read(`../page/${name}`);
    assert.doesNotMatch(text, /https?:|fetch\(|XMLHttpRequest|WebSocket|EventSource|sendBeacon|url\(|import\(/, name);
    assert.doesNotMatch(text, /innerHTML|insertAdjacentHTML|document\.write|\beval\b|localStorage|sessionStorage|indexedDB|console\./, name);
  }
});
});
