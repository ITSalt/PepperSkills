// The version of the program and its update. Nothing in here comes from a
// database, so it stays on the screen when one is locked.
import { t } from './texts.js';
import { adrift, answerButton, button, byId, changed, clearFailure, forget, h, hold, poll, say, showFailure, state, view } from './app.js';

/** What the program says of itself and of a newer version. */
let known = null;
let open = false;
/** The owner has to agree first that something is lost. */
let asking = false;
let busy = false;
/** The answer to the last question of the owner. */
let said = null;

async function request(op, values = {}) {
  let answer;
  try {
    answer = await window.__TAURI__.core.invoke('call', { request: { op, ...values } });
  } catch {
    answer = { failure: { code: 'lost', saved: 'no', detail: '' } };
  }
  if (answer.failure) throw answer.failure;
  known = answer.ok;
}

/** What the database does not hold yet and would be gone after the update. */
function unsaved() {
  return Boolean((view.editor && changed().length) || view.importing || state.importing || view.choosing);
}

/** One action at a time. A failure says that this version goes on. */
async function run(action) {
  if (busy) return;
  busy = true;
  said = null;
  clearFailure();
  drawUpdate();
  try {
    await action();
  } catch (failure) {
    // Nothing is being asked any more.
    said = null;
    if (!failure.code) throw failure;
    if (failure.code === 'update_unsaved') asking = true;
    else {
      await request('update_state').catch(() => {});
      showFailure(failure);
    }
  } finally {
    busy = false;
    drawUpdate();
    (byId('adrift-again') ?? byId('update-title'))?.focus();
  }
}

const check = () => run(async () => {
  said = t('update_checking');
  drawUpdate();
  await request('update_check', { manual: true });
  said = known.new ? null : t('update_latest');
});

async function progress() {
  while (busy && !asking) {
    await request('update_state').catch(() => {});
    if (known.stage !== 'loading' && known.stage !== 'found') return;
    drawUpdate();
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

/** The one press: load, check, ask if something would be lost, replace. */
const start = () => run(async () => {
  if (known.stage !== 'ready') {
    progress();
    await request('update_load');
  }
  await install(false);
});

/** What is typed after the last look would be gone without a question. So nothing
 *  can be typed from here until the program ends or has refused. */
async function install(drops) {
  const release = hold();
  if (!release) throw { code: 'busy', saved: 'no', detail: '' };
  try {
    asking = !drops && unsaved();
    if (asking) return release();
    await request('update_install', { drops });
  } catch (failure) {
    // The database can be closed by now. Its screen comes before any input. Without an
    // answer about it the form goes: nothing is lost with it that was not asked about.
    await poll(true).then((seen) => { if (!seen) adrift(); }).finally(release);
    throw failure;
  }
  forget();
  say(t('update_installed'), true);
  // Only the words about the end are left in here.
  byId('update').inert = false;
}

function automatic() {
  return h('label', { class: 'check' },
    h('input', {
      type: 'checkbox', id: 'update-automatic', checked: known.automatic, disabled: busy,
      onchange: (event) => run(() => request('update_automatic', { on: event.target.checked })),
    }), t('update_automatic'));
}

function panel() {
  const title = (text) => h('h2', { id: 'update-title', tabindex: -1 }, text);
  const hide = (text) => button(text, () => {
    open = false;
    drawUpdate();
    byId('update-open').focus();
  }, { id: 'update-hide' });
  if (!known.updates) return [title(t('updates')), h('p', {}, t('update_not_here')), h('div', { class: 'actions' }, hide(t('close')))];
  if (!known.new) {
    return [title(t('updates')), said ? h('p', { id: 'update-said' }, said) : null,
      h('div', { class: 'actions' },
        button(t('update_check'), check, { id: 'update-check' }), automatic(), hide(t('close')))];
  }
  const { version, notes } = known.new;
  if (known.stage === 'installed') return [title(t('update_installed'))];
  if (known.stage === 'loading') return [title(t('update_loading', { version, percent: known.percent ?? 0 }))];
  if (asking) {
    return [title(t('update_found', { version })), h('p', { role: 'alert', id: 'update-ask' }, t('update_ask')),
      h('div', { class: 'actions' },
        answerButton(t('update_drop'), () => run(() => install(true)), { id: 'update-drop-yes' }),
        button(t('update_keep'), () => {
          asking = false;
          drawUpdate();
          byId('update-title').focus();
        }, { id: 'update-keep' }))];
  }
  return [title(t('update_found', { version })),
    h('p', { id: 'update-notes' }, notes[document.documentElement.lang === 'ru' ? 'ru' : 'en']),
    h('p', { class: 'muted' }, t('update_about')),
    h('div', { class: 'actions' },
      button(t('update_start'), start, { id: 'update-start', class: 'primary' }), hide(t('update_later')), automatic())];
}

/** The number of the version is always there, the rest when it is wanted. */
export function drawUpdate() {
  if (!known) return;
  if (asking && !unsaved()) asking = false;
  byId('version').replaceChildren(t('version', { version: known.version }), ' ',
    button(t('updates'), () => {
      open = !open;
      drawUpdate();
      if (open) byId('update-title').focus();
    }, { id: 'update-open', class: 'quiet', 'aria-expanded': open ? 'true' : 'false' }));
  byId('update').replaceChildren(...(open ? panel().filter(Boolean) : []));
}

/** After the start of the program: the program decides whether it asks today. */
export async function startUpdates() {
  await request('update_state').catch(() => {});
  drawUpdate();
  try {
    await request('update_check', { manual: false });
  } catch (failure) {
    if (!failure.code) throw failure;
    showFailure(failure);
  }
  if (known?.new) open = true;
  drawUpdate();
}
