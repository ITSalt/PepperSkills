// The backup of the database, the check of one, and the change of the phrase. The
// program writes, opens and compares: the page only says what came of it. A phrase
// leaves its input with the answer.
import { t } from './texts.js';
import {
  act, become, button, byId, call, change, clearFailure, field, focus, goesOn, h, loadList, lock, long, render, say, screen, state, view,
} from './app.js';

const date = (seconds) => new Date(seconds * 1000).toLocaleString(document.documentElement.lang);

/** `first` gets the focus. The state on the page can be from before the last change. */
export function openSafety(first = 'safety-title') {
  return act(async () => {
    if (!await goesOn(await call('state'))) return;
    view.safety = { made: null, chosen: null, found: null, changed: false };
    redraw(first);
  });
}

export function closeSafety() {
  view.safety = null;
  render();
  act(loadList);
}

function redraw(first) {
  render();
  focus(byId(first));
}

function emptyInputs() {
  for (const input of screen.querySelectorAll('input')) input.value = '';
}

// ----------------------------------------------------------------- reminders

/** What the owner should do about the copies and the phrase, over the list. */
export function reminders() {
  const { due } = state.backup;
  if (!due && !state.returned) return null;
  return h('section', { id: 'reminders', class: 'note', 'aria-label': t('safety') },
    state.returned ? h('div', { id: 'returned' }, h('p', {}, t('phrase_returned')),
      state.read_only ? null : button(t('phrase_returned_change'), () => openSafety('phrase-now'), { id: 'returned-change' }),
      button(t('phrase_returned_right'), () => act(async () => {
        become(await call('phrase_right'));
        render();
        await loadList();
      }), { id: 'returned-right' })) : null,
    due ? h('div', { id: 'due' }, h('p', {}, t(`due_${due}`)),
      button(t('backup_save'), async () => {
        await openSafety();
        if (view.safety) save(false);
      }, { id: 'due-save' })) : null);
}

// -------------------------------------------------------------------- backup

/** The first copy asks for the folder, and so does the button for another one. */
async function save(another) {
  let ready = true;
  if (another || !state.backup.folder) {
    ready = false;
    await act(async () => {
      const next = await call('backup_pick');
      // Without an answer the owner has cancelled.
      if (!next) return;
      become(next);
      ready = true;
    });
  }
  if (!ready) return;
  await long('backing_up', async () => {
    view.safety.made = null;
    let next;
    try {
      next = await change('back_up', {}, 'backup_locked');
    } catch (error) {
      // What was said of an earlier copy must not stand next to the failure.
      if (view.safety) redraw('safety-title');
      throw error;
    }
    if (!await goesOn(next)) return;
    Object.assign(view.safety, { made: next.made, changed: false });
    redraw('backup-made');
  });
}

function backupPart() {
  const { folder, saved, current, due } = state.backup;
  const { made } = view.safety;
  return h('section', { class: 'about', id: 'backup' },
    h('h2', {}, t('backup_title')),
    h('p', {}, t('backup_about')),
    made ? h('div', { id: 'backup-made', role: 'status', tabindex: -1 },
      h('p', {}, h('strong', {}, t('backup_made'))),
      h('p', { class: 'path', id: 'backup-name' }, t('backup_file', { name: made.name })),
      h('p', {}, t('backup_time', { date: date(made.saved) })),
      made.unrecorded ? h('p', { class: 'note' }, t('backup_unrecorded')) : null) : null,
    !made && saved ? h('p', { id: 'backup-last' }, `${t('backup_last', { date: date(saved) })}${current ? '' : ` ${t('backup_behind')}`}`) : null,
    !made && due ? h('p', { class: 'note', id: 'backup-due' }, t(`due_${due}`)) : null,
    folder ? h('p', { class: 'muted path' }, t('backup_folder_now', { folder })) : null,
    h('div', { class: 'actions' },
      button(t('backup_save'), () => save(false), { id: 'backup-save', class: 'primary' }),
      folder ? button(t('backup_another'), () => save(true), { id: 'backup-another' }) : null));
}

// --------------------------------------------------------------------- check

function checkResult() {
  const { found } = view.safety;
  if (!found) return null;
  const count = (found.added ?? 0) + (found.removed ?? 0) + (found.changed ?? 0);
  const kind = !found.opens ? (found.phrase ? 'wrong' : found.damaged ? 'damaged' : 'closed')
    : found.same ? 'same' : count || found.groups ? 'differs' : 'near';
  return h('div', { id: 'check-found', 'data-found': kind, role: 'status', tabindex: -1, class: found.opens ? null : 'note' },
    h('p', {}, t(`check_${kind}`, found)),
    found.groups ? h('p', {}, t('check_groups')) : null);
}

function checkPart() {
  const { chosen } = view.safety;
  const pick = () => act(async () => {
    const name = await call('check_pick');
    if (!name) return;
    Object.assign(view.safety, { chosen: name, found: null });
    redraw('check-phrase');
  });
  const submit = (event) => {
    event.preventDefault();
    const phrase = byId('check-phrase').value;
    long('checking', async () => {
      view.safety.found = null;
      try {
        view.safety.found = await call('check_backup', { phrase });
      } finally {
        emptyInputs();
      }
      redraw('check-found');
      say('');
    });
  };
  return h('section', { class: 'about', id: 'check' },
    h('h2', {}, t('check_title')),
    h('p', {}, t('check_about')),
    h('div', { class: 'actions' }, button(t('check_pick'), pick, { id: 'check-pick' })),
    chosen ? h('form', { id: 'check-form', onsubmit: submit },
      h('p', { class: 'path' }, t('check_file', { name: chosen })),
      field('check-phrase', t('check_phrase'), { type: 'password', required: true }),
      h('div', { class: 'actions' }, h('button', { type: 'submit', tabindex: 0 }, t('check_start')))) : null,
    checkResult());
}

// -------------------------------------------------------------------- phrase

function changePart() {
  const title = h('h2', {}, t('change_title'));
  if (state.read_only) return h('section', { class: 'about', id: 'change' }, title, h('p', {}, t('change_read_only')));
  const submit = (event) => {
    event.preventDefault();
    const [former, phrase, again] = ['phrase-now', 'phrase-next', 'phrase-again'].map((id) => byId(id).value);
    if (phrase !== again) {
      say(t('phrases_differ'));
      byId('phrase-again').select();
      return;
    }
    long('changing', async () => {
      let next;
      try {
        next = await change('change_phrase', { former, phrase }, 'changed_locked');
      } finally {
        emptyInputs();
      }
      if (!await goesOn(next)) return;
      Object.assign(view.safety, { changed: true, made: null, found: null });
      redraw('changed');
    });
  };
  return h('section', { class: 'about', id: 'change' }, title,
    h('ul', { id: 'change-about' }, ['file', 'phone', 'copies', 'backup'].map((name) => h('li', {}, t(`change_${name}`)))),
    h('form', { id: 'change-form', onsubmit: submit },
      field('phrase-now', t('phrase_now'), { type: 'password', required: true }),
      field('phrase-next', t('phrase_next'), { type: 'password', required: true }),
      field('phrase-again', t('phrase_next_again'), { type: 'password', required: true }),
      h('div', { class: 'actions' }, h('button', { type: 'submit', tabindex: 0 }, t('change_start')))));
}

// -------------------------------------------------------------------- screen

export function safetyScreen() {
  const close = () => {
    clearFailure();
    closeSafety();
  };
  return [
    h('header', {},
      h('h1', { id: 'safety-title', tabindex: -1 }, t('safety_title', { name: state.file.name })),
      button(t('back'), close, { id: 'back' }),
      button(t('lock'), lock, { id: 'lock' })),
    // The next step comes first: without a new copy only the former phrase helps.
    view.safety.changed ? h('div', { class: 'question', id: 'changed', role: 'status', tabindex: -1 },
      h('p', {}, t('changed')),
      h('div', { class: 'actions' }, button(t('backup_save'), () => save(false), { id: 'changed-save', class: 'primary' }))) : null,
    backupPart(),
    checkPart(),
    changePart(),
    elsewhere(),
  ].filter(Boolean);
}

/** One page about a new computer: the path itself is the usual one. */
export function elsewhere() {
  return h('details', { class: 'elsewhere', id: 'elsewhere' },
    h('summary', { tabindex: 0 }, t('elsewhere')),
    h('ol', {}, ['install', 'file', 'open', 'phrase', 'after'].map((name) => h('li', {}, t(`elsewhere_${name}`)))));
}
