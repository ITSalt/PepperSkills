// The way of an action through the finished application, by its own buttons. Invented
// data. ci/agents is the agent on the other side of a real sshd.
// `api` is the address of a test server, or null. `file` is the one of the settings.
// `seen` fails until the agent has got the result, and `owner` until the command that it
// is given has run on the server: then it is what that has printed.
async function walkAgents(account, api, file, seen, owner) {
  const PHRASE = 'invented phrase 7319';
  // What the program of ci/agents expects.
  const SECRET = 'pv-synthetic-секрет-7f3a';
  // ci/agents looks for this one in the file, and nowhere else.
  const SETTING = 'pv-synthetic-setting-7f3a';
  const report = { steps: [] };
  const screen = document.getElementById('screen');
  const get = (selector) => document.querySelector(selector);
  const press = (selector) => {
    if (!get(selector)) throw new Error(`no ${selector}`);
    get(selector).click();
  };
  const type = (selector, text) => {
    if (!get(selector)) throw new Error(`no ${selector}`);
    get(selector).value = text;
    get(selector).dispatchEvent(new Event('input', { bubbles: true }));
  };
  const until = async (what, check, seconds = 60) => {
    const end = Date.now() + seconds * 1000;
    while (!(await check())) {
      if (Date.now() > end) throw new Error(`waited for: ${what}; ${screen.className}; ${get('#failure').textContent}; ${get('#agents').textContent}; ${get('#asked').textContent}`);
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    report.steps.push(what);
  };
  const choose = (selector, value) => {
    get(selector).value = value;
    get(selector).dispatchEvent(new Event('change'));
  };
  /** The form of a new action with the entry that there is. */
  const start = async (name, kind, environment = 'stage') => {
    press('#action-add');
    await until('the entries', () => get('#action-entry option'));
    type('#action-project', 'demo');
    choose('#action-kind', kind);
    choose('#action-environment', environment);
    type('#action-name', name);
    get('#action-entry').selectedIndex = 0;
    get('#action-entry').dispatchEvent(new Event('change'));
    if (kind === 'program') await until('the fields', () => get('[data-field=Notes]'));
  };
  /** Say yes to the request for this action. The card is what it has shown. The next request
   *  can come before the page says how this one has ended, so that is for the end. */
  const allow = async (name) => {
    await until(`the request for ${name}`, () => get('#asked-yes:not([disabled])') && get('#asked .address').textContent.endsWith(`/${name}`), 90);
    const asked = get('#asked').textContent;
    await until('the pause before an answer', () => !get('#asked-yes').matches('[data-waiting]'));
    press('#asked-yes');
    // The end of a short action, or the next request, can be there at once.
    await until('the accepted answer', () => !get('#asked-yes') || !get('#asked .address').textContent.endsWith(`/${name}`));
    return asked;
  };
  const at = (session) => screen.className === session && !document.body.classList.contains('working');
  try {
    await until('the start screen', () => at('start') && get('#agents-open'));
    press('#screen .actions .primary');
    await until('the form of a new database', () => at('new'));
    type('#phrase', PHRASE);
    type('#again', PHRASE);
    press('form [type=submit]');
    await until('the new database', () => at('open') && get('#entries p'));
    press('#add');
    type('#Title', 'Stage server');
    type('#Password', SECRET);
    type('#Notes', SECRET);
    press('#save');
    await until('the entry', () => at('open') && get('#edit'));
    for (const name of ['TOKEN', 'KEEP']) {
      press('#setting');
      type('#setting-name', name);
      type('#setting-value', SETTING);
      press('#setting-yes');
      await until(`the setting ${name}`, () => at('open') && get(`[data-setting-remove=${name}]`));
    }

    press('#agents-open');
    press('#server-add');
    type('#server-name', 'Test stand');
    type('#server-address', 'server');
    type('#server-account', account);
    press('#server-save');
    await until('the connection to the server', () => get('[data-link=reached]'));

    press('#target-add');
    type('#target-name', 'app');
    type('#target-service', 'demo');
    type('#target-file', file);
    press('#target-save');
    await until('the receiver on the server', () => get('[data-command]'));
    const command = get('[data-command]').textContent;
    let printed = '';
    await until('the command of the owner', () => owner(command).then((text) => { printed = text; return true; }, () => false));
    type('[data-line]', printed);
    press('[data-connect]');
    await until('the connection to the target', () => get('[data-checked=fine]'));

    await start('smoke', 'program');
    press('[data-field=Password] input[type=checkbox]');
    get('[data-field=Password] input:not([type])').value = 'TOKEN';
    press('[data-field=Notes] input[type=checkbox]');
    get('[data-field=Notes] select').value = 'input';
    press('#action-choose');
    await until('the program', () => get('#action-program code'));
    type('#action-arguments', 'check');
    press('#action-save');
    await until('the action', () => get('[data-action]'));
    if (api) {
      await start('health', 'call');
      type('#call-url', api);
      press('#call-private');
      press('#action-save');
      await until('the call', () => document.querySelectorAll('[data-action]').length === 2);
    }
    const former = document.querySelectorAll('[data-action]').length;
    await start('settings', 'deploy', 'prod');
    await until('the names of the settings', () => get('#deploy-settings').textContent.includes('KEEP, TOKEN'));
    press('#action-save');
    await until('the delivery', () => document.querySelectorAll('[data-action]').length > former);
    press('#agents-switch');
    await until('requests over the connection', () => get('[data-link=connected]'));

    // The request comes over another screen.
    press('#agents-back');
    report.asked = [await allow('smoke')];
    if (api) report.asked.push(await allow('health'));
    await until('the plan of the server', () => get('#asked-plan[data-plan=ready]'), 90);
    const names = (kind) => [...document.querySelectorAll(`#asked [data-names=${kind}] li`)].map((one) => one.textContent).join();
    report.plan = { added: names('added'), overwritten: names('overwritten'), removed: names('removed') };
    if (Object.values(report.plan).join(';') !== 'TOKEN;KEEP;OLD') throw new Error(`the card has another plan: ${get('#asked').textContent}`);
    report.asked.push(await allow('settings'));
    if (!report.asked.at(-1).includes(file)) throw new Error('the card does not name the file');
    const ends = () => [...document.querySelectorAll('#asked [data-ended]')].map((one) => one.dataset.ended);
    await until('the end of each', () => ends().length === report.asked.length);
    report.ended = ends();
    if (report.ended.some((state) => state !== 'succeeded')) throw new Error(`the actions have ended as ${report.ended}: ${get('#asked').textContent}`);
    press('#agents-open');
    await until('the journal', () => get('#journal li'));
    report.journal = [...document.querySelectorAll('#journal li')].map((line) => line.textContent);
    // The card of the entry behind this shows its note, as it should.
    const shown = `${get('#agents').outerHTML}${report.asked}`;
    if (shown.includes(SECRET) || shown.includes(SETTING)) throw new Error('a value is in the section');
    await until('the agent with the result', () => seen().then(() => true, () => false));
    report.failed = null;
  } catch (error) {
    report.failed = String(error.message ?? error);
  }
  return report;
}
