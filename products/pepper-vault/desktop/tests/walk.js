// The owner's path through the page, by its own buttons. The page test runs
// it in Chromium, and `--probe` in the finished application. Invented data.
// `event` makes the system tell of 'sleep', a locked 'screen' or another 'user'.
async function walk(event) {
  const PHRASE = 'invented phrase 7319';
  const FIRST = 'synthetic-first-7319';
  const report = { page: location.href, title: document.title, language: document.documentElement.lang, steps: [], milliseconds: {} };
  const screen = document.getElementById('screen');
  const get = (selector) => document.querySelector(selector);
  const press = (selector) => {
    const button = get(selector);
    if (!button) throw new Error(`no ${selector}`);
    button.click();
  };
  const type = (selector, text) => {
    const input = get(selector);
    if (!input) throw new Error(`no ${selector}`);
    input.value = text;
    input.dispatchEvent(new Event('input', { bubbles: true }));
  };
  const until = async (what, check) => {
    const start = Date.now();
    const end = start + 60000;
    while (!check()) {
      if (Date.now() > end) {
        const failure = document.getElementById('failure').textContent;
        throw new Error(`waited for: ${what}; ${screen.className}; ${failure}`);
      }
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    report.steps.push(what);
    report.milliseconds[what] = Date.now() - start;
  };
  const idle = () => !document.body.classList.contains('working');
  const at = (session) => screen.className === session && idle();
  const status = () => document.getElementById('status').textContent;
  const card = () => document.getElementById('card')?.textContent ?? '';
  const unlock = async (phrase) => {
    type('#phrase', phrase);
    press('form [type=submit]');
  };
  try {
    await until('the start screen', () => at('start') && get('.actions .primary'));
    report.styled = getComputedStyle(document.body).display === 'flex';
    if (!report.styled) throw new Error('no styles');
    press('.actions .primary');
    await until('the form of a new database', () => at('new'));
    type('#phrase', PHRASE);
    type('#again', PHRASE);
    press('form [type=submit]');
    await until('the new database', () => at('open') && get('#entries p'));

    press('#add');
    type('#Title', 'Mail');
    type('#UserName', 'demo-user');
    type('#Password', FIRST);
    press('#save');
    await until('the new entry', () => idle() && card().includes('demo-user') && status() !== '');
    if (document.body.textContent.includes(FIRST)) throw new Error('the password is shown unasked');

    press('[data-show=Password]');
    await until('the password after asking', () => card().includes(FIRST));
    press('[data-copy=Password]');
    await until('the copied password', () => status().includes('30'));

    press('#edit');
    press('#generate');
    await until('a generated password', () => get('#Password').value.length === 20);
    const generated = get('#Password').value;
    type('#Notes', 'first line\nsecond line');
    press('#save');
    await until('the changed entry', () => idle() && card().includes('second line'));

    type('#search', 'nothing like this');
    await until('an empty search', () => !get('#entries li'));
    type('#search', 'MAIL demo');
    await until('a search that finds', () => document.querySelectorAll('#entries li').length === 1);

    press('#lock');
    await until('the locked screen', () => at('locked'));
    for (const value of [FIRST, generated, 'demo-user', 'second line']) {
      if (document.documentElement.outerHTML.includes(value)) throw new Error('a value stays after locking');
    }
    await unlock('another phrase');
    await until('the refusal of a wrong phrase', () => at('locked') && get('#failure p'));
    await unlock(PHRASE);
    await until('the database again', () => at('open') && get('#entries li button'));
    press('#entries li button');
    await until('the entry again', () => card().includes('second line'));
    press('[data-show=Password]');
    await until('the generated password again', () => card().includes(generated));

    const none = (when) => {
      for (const value of [FIRST, generated, 'demo-user', 'second line', 'third line']) {
        if (document.documentElement.outerHTML.includes(value)) throw new Error(`a value stays after ${when}`);
      }
    };
    for (const name of ['sleep', 'screen', 'user']) {
      await event(name);
      await until(`locked by the event: ${name}`, () => at('locked'));
      none(name);
      await unlock(PHRASE);
      await until(`the database after: ${name}`, () => at('open') && get('#entries li button'));
      press('#entries li button');
      await until(`the entry after: ${name}`, () => card().includes('second line'));
    }
    // An unlock that is on its way does not open the database again.
    press('#lock');
    await until('locked before an unlock', () => at('locked'));
    await unlock(PHRASE);
    await event('screen');
    await until('locked during an unlock', () => at('locked'));
    await new Promise((resolve) => setTimeout(resolve, 1500));
    if (!at('locked')) throw new Error('an unlock from before the event opened the database');
    none('an unlock');
    await unlock(PHRASE);
    await until('the database after the unlock', () => at('open') && get('#entries li button'));
    press('#entries li button');
    await until('the entry after the unlock', () => card().includes('second line'));
    // The same while a save is under way: it ends first.
    press('#edit');
    type('#Notes', 'third line');
    press('#save');
    const session = async () => (await window.__TAURI__.core.invoke('call', { request: { op: 'state' } })).ok?.session;
    while (await session() !== 'working') if (idle()) throw new Error('the save was over too soon');
    await event('sleep');
    await until('locked after the save', () => at('locked'));
    none('a save');
    report.interrupted = status();
    await unlock(PHRASE);
    await until('the database after the save', () => at('open') && get('#entries li button'));
    press('#entries li button');
    await until('the saved change', () => card().includes('third line'));

    // Back to the version before it, and forward again.
    for (const text of ['second line', 'third line']) {
      press('#history');
      await until(`the earlier versions: ${text}`, () => at('history') && get('[data-kept]'));
      press('[data-kept]');
      await until(`what differs: ${text}`, () => idle() && get('#restore'));
      press('#restore');
      press('#restore-yes');
      await until(`the database: ${text}`, () => at('open') && get('#entries li button'));
      press('#entries li button');
      await until(`the entry: ${text}`, () => card().includes(text));
    }
    press('#remove');
    press('#remove-yes');
    await until('the entry in the recycle bin', () => idle() && get('#entries p') && !get('#entries li'));
    press('#lock');
    await until('the end', () => at('locked'));
    report.failed = null;
  } catch (error) {
    report.failed = String(error.message ?? error);
  }
  return report;
}
