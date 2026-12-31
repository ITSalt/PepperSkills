// The way of an action through the finished application, by its own buttons. Invented
// data. ci/agents is the agent on the other side of a real sshd.
// `seen` fails until the agent has got the result.
async function walkAgents(account, seen) {
  const PHRASE = 'invented phrase 7319';
  // What the program of ci/agents expects.
  const SECRET = 'pv-synthetic-секрет-7f3a';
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

    press('#agents-open');
    press('#server-add');
    type('#server-name', 'Test stand');
    type('#server-address', 'server');
    type('#server-account', account);
    press('#server-save');
    await until('the connection to the server', () => get('[data-link=reached]'));

    press('#action-add');
    await until('the entries', () => get('#action-entry option'));
    type('#action-project', 'demo');
    get('#action-environment').value = 'stage';
    type('#action-name', 'smoke');
    get('#action-entry').selectedIndex = 0;
    get('#action-entry').dispatchEvent(new Event('change'));
    await until('the fields', () => get('[data-field=Notes]'));
    press('[data-field=Password] input[type=checkbox]');
    get('[data-field=Password] input:not([type])').value = 'TOKEN';
    press('[data-field=Notes] input[type=checkbox]');
    get('[data-field=Notes] select').value = 'input';
    press('#action-choose');
    await until('the program', () => get('#action-program code'));
    type('#action-arguments', 'check');
    press('#action-save');
    await until('the action', () => get('[data-action]'));
    press('#agents-switch');
    await until('requests over the connection', () => get('[data-link=connected]'));

    // The request comes over another screen.
    press('#agents-back');
    await until('the request of the agent', () => get('#asked-yes'), 90);
    report.asked = get('#asked').textContent;
    await until('the pause before an answer', () => !get('#asked-yes').matches('[data-waiting]'));
    press('#asked-yes');
    await until('the running program', () => get('#asked').textContent !== '' && !get('#asked-no') && !get('#asked [data-ended]'));
    await until('its end', () => get('#asked [data-ended]'));
    report.ended = get('#asked [data-ended]').dataset.ended;
    press('#agents-open');
    await until('the journal', () => get('#journal li'));
    report.journal = [...document.querySelectorAll('#journal li')].map((line) => line.textContent);
    // The card of the entry behind this shows its note, as it should.
    if (`${get('#agents').outerHTML}${report.asked}`.includes(SECRET)) throw new Error('a value is in the section');
    if (report.ended !== 'succeeded') throw new Error(`the action has ended as ${report.ended}`);
    await until('the agent with the result', () => seen().then(() => true, () => false));
    report.failed = null;
  } catch (error) {
    report.failed = String(error.message ?? error);
  }
  return report;
}
