// The update by its own buttons, in the finished application: the version before
// it runs this, then the version after it. Invented data.
// `mark` keeps the database file of this moment for a comparison.
async function walkUpdate(after, mark) {
  const PHRASE = 'invented phrase 7319';
  const report = { steps: [] };
  const screen = document.getElementById('screen');
  const get = (selector) => document.querySelector(selector);
  const press = (selector) => {
    if (!get(selector)) throw new Error(`no ${selector}`);
    get(selector).click();
  };
  const type = (selector, text) => {
    get(selector).value = text;
    get(selector).dispatchEvent(new Event('input', { bubbles: true }));
  };
  const until = async (what, check) => {
    const end = Date.now() + 60000;
    while (!check()) {
      if (Date.now() > end) throw new Error(`waited for: ${what}; ${screen.className}; ${get('#failure').textContent}; ${get('#update').textContent}`);
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    report.steps.push(what);
  };
  const at = (session) => screen.className === session && !document.body.classList.contains('working');
  try {
    await until('the start screen', () => at('start') && get('#version').textContent !== '');
    report.shown = get('#version').textContent;
    if (after) {
      press('.recent');
      await until('the database', () => at('locked'));
      type('#phrase', PHRASE);
      press('form [type=submit]');
      await until('the entry from before', () => at('open') && get('#entries li')?.textContent.includes('Mail'));
      press('#update-open');
      press('#update-check');
      // The first words say only that it asks.
      const asking = get('#update-said').textContent;
      await until('no newer version', () => {
        // Until the former version has ended, the update is still busy with removing it.
        if (/loaded already|уже проверяется/.test(get('#failure').textContent)) press('#update-check');
        return ![undefined, asking].includes(get('#update-said')?.textContent);
      });
      if (get('#update-start')) throw new Error('it finds a newer version than itself');
      report.failed = null;
      return report;
    }
    await until('the newer version, unasked', () => get('#update-start'));
    press('#screen .actions .primary');
    await until('the form of a new database', () => at('new'));
    type('#phrase', PHRASE);
    type('#again', PHRASE);
    press('form [type=submit]');
    await until('the new database', () => at('open') && get('#entries p'));
    press('#add');
    type('#Title', 'Mail');
    press('#save');
    await until('the entry', () => at('open') && get('#edit'));
    await mark();
    press('#edit');
    type('#Notes', 'not saved');
    press('#update-start');
    await until('the question about the change', () => get('#update-ask'));
    if (get('#Notes')?.value !== 'not saved') throw new Error('the change is gone before the answer');
    press('#update-keep');
    press('#cancel');
    // This version ends here, and the next one goes on.
    press('#update-start');
    await until('a failure', () => get('#failure').textContent !== '');
    throw new Error(get('#failure').textContent);
  } catch (error) {
    report.failed = String(error.message ?? error);
    return report;
  }
}
