// The owner's path through the page, by its own buttons. The page test runs
// it in Chromium, and `--probe` in the finished application. Invented data.
// `event` makes the system tell of 'sleep', a locked 'screen' or another 'user'.
// With `expected`, the records in the report of such a walk, it is another computer:
// its only file is the last backup of that walk.
async function walk(event, expected = null) {
  const PHRASE = 'invented phrase 7319';
  const NEXT = 'changed phrase 2846';
  const FIRST = 'synthetic-first-7319';
  const GROUP = 'Synthetic bank cards';
  const report = { page: location.href, title: document.title, language: document.documentElement.lang, steps: [], milliseconds: {} };
  const screen = document.getElementById('screen');
  const get = (selector) => document.querySelector(selector);
  const press = (selector) => {
    const button = get(selector);
    if (!button) throw new Error(`no ${selector}`);
    button.click();
  };
  /** A question takes no answer in its first moment, and none before its outcome is shown. */
  const answer = async (selector) => {
    while (get(selector)?.matches('[data-waiting], [aria-disabled=true]')) await new Promise((resolve) => setTimeout(resolve, 50));
    press(selector);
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
  const groups = () => document.getElementById('groups')?.textContent ?? '';
  const unlock = async (phrase) => {
    type('#phrase', phrase);
    press('form [type=submit]');
  };
  /** Every entry with every field, as the owner sees it after asking for each. */
  const records = async () => {
    const found = [];
    for (const id of [...document.querySelectorAll('#entries [data-id]')].map((one) => one.dataset.id)) {
      get(`[data-id="${id}"]`).click();
      await until(`entry ${found.length + 1} of all`, () => idle() && get(`[data-id="${id}"][aria-current]`));
      for (const show of document.querySelectorAll('#card [data-show]')) {
        show.click();
        await until(`its ${show.dataset.show}`, () => show.closest('.row').querySelector('[data-open]'));
      }
      found.push([get('#entry-title').textContent, get('#entry-group').textContent,
        ...[...document.querySelectorAll('#card [data-value]')].map((one) => `${one.dataset.value}: ${one.textContent}`)]);
    }
    return found.sort((one, other) => (JSON.stringify(one) < JSON.stringify(other) ? -1 : 1));
  };
  try {
    await until('the start screen', () => at('start') && get('#screen .actions .primary'));
    report.styled = getComputedStyle(document.body).display === 'flex';
    if (!report.styled) throw new Error('no styles');
    if (expected) {
      press('#screen .actions button:not(.primary)');
      await until('the backup as a database', () => at('locked'));
      await unlock(PHRASE);
      await until('the refusal of the former phrase', () => at('locked') && get('#failure p'));
      await unlock(NEXT);
      await until('the database from the backup', () => at('open') && get('#entries li button'));
      report.records = await records();
      if (JSON.stringify(report.records) !== JSON.stringify(expected)) throw new Error('the backup holds other records');
      // It is a database like any other.
      press('#edit');
      type('#Title', 'Written on another computer');
      press('#save');
      await until('a change on the other computer', () => idle() && card().includes('Written on another computer'));
      press('#lock');
      await until('the end', () => at('locked'));
      report.failed = null;
      return report;
    }
    press('#screen .actions .primary');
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
      for (const value of [FIRST, generated, 'demo-user', 'second line', 'third line', GROUP]) {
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
      await answer('#restore-yes');
      await until(`the database: ${text}`, () => at('open') && get('#entries li button'));
      press('#entries li button');
      await until(`the entry: ${text}`, () => card().includes(text));
    }

    // A group, its new name, and the entry in it.
    press('#add-group');
    type('#group-name', 'Cards');
    press('#save');
    await until('the new group', () => idle() && groups().includes('Cards'));
    press('#edit-group');
    type('#group-name', GROUP);
    press('#save');
    await until('the renamed group', () => idle() && groups().includes(GROUP) && !groups().includes('Cards'));
    press('#groups li button');
    await until('all entries', () => get('#entries li button'));
    press('#entries li button');
    await until('the entry before the move', () => get('#move'));
    press('#move');
    await answer('#move-yes');
    await until('the entry in the group', () => idle() && get('#entry-group').textContent.includes(GROUP));
    press('#lock');
    await until('locked with a group', () => at('locked'));
    none('locking with a group');
    await unlock(PHRASE);
    await until('the group after locking', () => at('open') && groups().includes(GROUP) && get('#entries li button'));
    press('#entries li button');
    await until('the entry still in the group', () => get('#entry-group')?.textContent.includes(GROUP) && card().includes('third line'));

    // Into the recycle bin and back, then there again and gone for good.
    const recycle = async (time) => {
      press('#remove');
      await answer('#remove-yes');
      await until(`the entry in the recycle bin, ${time}`, () => idle() && get('#entries p') && !get('#entries li'));
      press('#groups li:last-child button');
      await until(`the recycle bin, ${time}`, () => get('#entries li button'));
      press('#entries li button');
      await until(`the entry of the bin, ${time}`, () => get('#purge'));
    };
    await recycle('first');
    press('#return');
    if (get('#target').selectedOptions[0].textContent !== GROUP) throw new Error('the former group is not offered');
    await answer('#return-yes');
    await until('the returned entry', () => idle() && get('#entry-group').textContent.includes(GROUP) && card().includes('third line'));
    press('#groups li button');
    await until('all entries again', () => get('#entries li button') && !get('#entry-group'));
    press('#entries li button');
    await until('the entry before the end', () => get('#remove'));
    await recycle('second');
    press('#purge');
    press('#ask-cancel');
    if (!get('#entries li button') || !get('#purge')) throw new Error('a refused deletion has changed something');
    press('#purge');
    await answer('#purge-yes');
    await until('the entry gone for good', () => idle() && get('#entries p') && !get('#entries li'));
    report.purged = status();

    // A file with old passwords: cancelled once, then saved and checked.
    const chosen = async (time) => {
      press('#import');
      await until(`the chosen file, ${time}`, () => at('import') && get('#import-read'));
      press('#import-read');
      await until(`the table, ${time}`, () => idle() && get('#import-counts'));
      if (document.body.textContent.includes('invented-import')) throw new Error('a value of the file is shown unasked');
    };
    const settled = async (time) => {
      for (let count = 1; get('#apply-yes'); count += 1) {
        if (count > 5) throw new Error('too many questions');
        get('#import-counts').dataset.old = 'yes';
        await answer('#apply-yes');
        await until(`answer ${count}, ${time}`, () => get('#import-counts:not([data-old])'));
      }
    };
    await chosen('first');
    await settled('first');
    press('#import-cancel');
    await until('the cancelled import', () => at('open') && get('#entries p') && !get('#entries li') && !groups().includes('passwords'));
    await chosen('second');
    press('#import-open [data-show]');
    await until('an open line after asking', () => get('#import-open').textContent.includes('invented words'));
    await event('screen');
    await until('locked during an import', () => at('locked'));
    if (document.documentElement.outerHTML.includes('invented words')) throw new Error('a line of the file stays after locking');
    await unlock(PHRASE);
    await until('the database without the import', () => at('open') && get('#entries p') && !groups().includes('passwords'));
    await chosen('third');
    await settled('third');
    await answer('#import-yes');
    await until('the saved import', () => idle() && get('#import-result'));
    report.imported = get('#import-result').textContent;
    press('#import-close');
    await until('the imported entries', () => at('open') && document.querySelectorAll('#entries li').length === 4);
    [...document.querySelectorAll('#entries li button')].find((one) => one.textContent.includes('Example shop')).click();
    await until('an imported entry', () => card().includes('shop-admin'));
    press('[data-show=Password]');
    await until('an imported password', () => card().includes('invented-import-one'));

    // Another device has changed the file: one answer takes its version.
    const shop = async (time, text) => {
      [...document.querySelectorAll('#entries li button')].find((one) => one.textContent.includes('Example shop')).click();
      await until(`the entry of the other device, ${time}`, () => card().includes(text));
    };
    press('#lock');
    await until('locked before the other device', () => at('locked'));
    await event('phone');
    await unlock(PHRASE);
    await until('the change of the other device', () => at('blocked') && get('#accept-yes'));
    if (document.querySelectorAll('[data-item]').length !== 1) throw new Error('another change than that of the other device');
    if (document.body.textContent.includes('phone-user')) throw new Error('a value of the other device is shown unasked');
    press('[data-show="0-0"]');
    await until('the value of the other device', () => get('[data-item]').textContent.includes('phone-user'));
    await answer('#accept-yes');
    await until('the version of the other device', () => at('open') && get('#entries li button'));
    await shop('in the file', 'phone-user');
    // Both sides have changed: a synchronization has left a copy.
    press('#edit');
    type('#Title', 'Example shop, own title');
    press('#save');
    await until('the own change', () => idle() && card().includes('own title'));
    press('#lock');
    await until('locked before the copy', () => at('locked'));
    await event('copy');
    await unlock(PHRASE);
    await until('the choice by field', () => at('blocked') && get('#choice-sum'));
    if (document.querySelectorAll('[data-item] input:checked').length !== 2) throw new Error('the changes of one side are not proposed');
    press('#choice-sum');
    await until('the result before writing', () => idle() && get('#choice-write-yes'));
    await answer('#choice-write-yes');
    await until('the copy that is in the way', () => idle() && get('#failure p'));
    await event('moved');
    await answer('#choice-write-yes');
    await until('the new version of both', () => at('open') && get('#entries li button'));
    report.chosen = status();
    await shop('and of this one', 'phone.example.com');
    if (!card().includes('own title') || !card().includes('phone-user')) throw new Error('a change is lost by the choice');
    report.records = await records();

    // A backup, and a look into it.
    if (!get('#due')) throw new Error('nothing reminds of the first backup');
    const saved = async (selector, time) => {
      press(selector);
      await until(`the backup, ${time}`, () => at('safety') && get('#backup-made'));
    };
    const checked = async (phrase, found) => {
      press('#check-pick');
      await until(`the file to check: ${found}`, () => idle() && get('#check-form') && !get('#check-found'));
      type('#check-phrase', phrase);
      press('#check-form [type=submit]');
      await until(`the checked backup: ${found}`, () => idle() && get(`#check-found[data-found="${found}"]`));
    };
    press('#safety');
    await until('the screen of the backups', () => at('safety'));
    await saved('#backup-save', 'first');
    await checked(PHRASE, 'same');

    // Another phrase, and a backup under it.
    type('#phrase-now', 'another phrase');
    type('#phrase-next', NEXT);
    type('#phrase-again', NEXT);
    press('#change-form [type=submit]');
    await until('the refusal of a wrong present phrase', () => idle() && get('#failure p'));
    type('#phrase-now', PHRASE);
    type('#phrase-next', NEXT);
    type('#phrase-again', NEXT);
    press('#change-form [type=submit]');
    await until('the changed phrase', () => idle() && get('#changed'));
    if ([...document.querySelectorAll('input')].some((input) => input.value)) throw new Error('a phrase stays in its field');
    await checked(PHRASE, 'same');
    await saved('#changed-save', 'under the new phrase');
    report.backup = get('#backup-name').textContent;
    await checked(PHRASE, 'wrong');
    await checked(NEXT, 'same');
    press('#lock');
    await until('locked after the change', () => at('locked'));
    await unlock(PHRASE);
    await until('the refusal of the former phrase', () => at('locked') && get('#failure p'));
    await unlock(NEXT);
    await until('the database with the new phrase', () => at('open') && get('#entries li button'));
    if (get('#reminders')) throw new Error('a reminder after a fresh backup');
    press('#lock');
    await until('the end', () => at('locked'));
    for (const phrase of [PHRASE, NEXT]) {
      if (document.documentElement.outerHTML.includes(phrase)) throw new Error('a phrase stays on the page');
    }
    report.failed = null;
  } catch (error) {
    report.failed = String(error.message ?? error);
  }
  return report;
}
