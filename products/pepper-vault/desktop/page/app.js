// The page. It asks the program for everything and keeps only what it shows.
// When the database locks, the screen and the values in here are dropped.
import { speak, t, failureText } from './texts.js';

const FIELDS = ['Title', 'UserName', 'Password', 'URL', 'Notes'];
const byId = (id) => document.getElementById(id);
const screen = byId('screen');

let state = { session: 'start', recent: [] };
let view = fresh();
let working = false;

/** What the owner looks at. Everything from a database is in here. */
function fresh() {
  return { group: null, query: '', selected: null, entry: null, editor: null, list: null, versions: null };
}

// ---------------------------------------------------------------- program

class Refused extends Error {
  constructor(failure) {
    super(failure.code);
    this.failure = failure;
  }
}

async function call(op, values = {}) {
  let answer;
  try {
    answer = await window.__TAURI__.core.invoke('call', { request: { op, ...values } });
  } catch {
    throw new Refused({ code: 'lost', saved: 'no', detail: '' });
  }
  if (answer.failure) throw new Refused(answer.failure);
  return answer.ok;
}

/** Run an action of the owner and show how it failed. */
async function act(action, keepFailure = false) {
  if (!keepFailure) clearFailure();
  try {
    await action();
  } catch (error) {
    if (!(error instanceof Refused)) throw error;
    await refresh();
    showFailure(error.failure);
  }
}

/** An action that takes seconds. Nothing else can be started meanwhile. */
async function long(text, action, keepFailure = false) {
  if (working) return;
  working = true;
  screen.inert = true;
  document.body.classList.add('working');
  say(t(text), true);
  try {
    await act(action, keepFailure);
  } finally {
    working = false;
    screen.inert = false;
    document.body.classList.remove('working');
    if (byId('status').dataset.lasting) say('');
  }
  if (state.session === 'blocked' && !view.versions) await compare();
}

/** What failed before stays on the screen: it is why the owner is here. */
function compare() {
  view.versions = [];
  return long('comparing', loadVersions, true);
}

async function refresh() {
  const before = state.session;
  const next = await call('state').catch(() => null);
  if (!next || next.session === 'working') return;
  state = next;
  if (state.session !== before) enter();
}

/** Another session state: drop what belonged to the former one. */
function enter() {
  const draft = state.session === 'blocked' || state.session === 'open' ? view.editor : null;
  view = fresh();
  view.editor = draft;
  render();
  if (state.session === 'open') return act(openList);
  // An action that is still running does it when it ends.
  if (state.session === 'blocked' && !working) return compare();
}

// ---------------------------------------------------------------- elements

/** Text only ever becomes a text node: nothing from a database is markup. */
function h(tag, attributes = {}, ...children) {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    if (value === null || value === undefined || value === false) continue;
    if (name.startsWith('on')) element.addEventListener(name.slice(2), value);
    else if (name === 'value') element.value = value;
    else element.setAttribute(name, value === true ? '' : value);
  }
  element.append(...children.flat().filter((child) => child !== null && child !== undefined));
  return element;
}

function button(text, action, attributes = {}) {
  // Without the explicit index the tab key passes over buttons on a Mac.
  return h('button', { type: 'button', tabindex: 0, onclick: action, ...attributes }, text);
}

/** No input of this page is remembered, corrected or suggested. */
const PLAIN = { autocomplete: 'off', autocorrect: 'off', autocapitalize: 'off', spellcheck: 'false' };

function field(id, label, attributes = {}, tag = 'input') {
  return h('div', { class: 'field' },
    h('label', { for: id }, label),
    h(tag, { id, ...PLAIN, ...attributes }));
}

function say(text, lasting = false) {
  const status = byId('status');
  status.textContent = text;
  if (lasting) status.dataset.lasting = 'yes';
  else delete status.dataset.lasting;
}

function clearFailure() {
  byId('failure').replaceChildren();
}

function showFailure({ code, saved, detail, edit }) {
  const known = edit || saved !== 'no' ? t(`saved_${saved}`) + ' ' : '';
  byId('failure').replaceChildren(
    h('p', {}, known + failureText(code, { detail })),
    detail ? h('details', {}, h('summary', { tabindex: 0 }, t('details')), h('code', {}, detail)) : '',
    button(t('close'), clearFailure));
}

/** A change of the database: its failure says whether it was saved. */
async function edit(op, values) {
  try {
    return await call(op, values);
  } catch (error) {
    if (error instanceof Refused) error.failure.edit = true;
    throw error;
  }
}

// ---------------------------------------------------------------- screens

function render() {
  byId('preview').replaceChildren(
    h('strong', {}, t('preview')),
    state.encrypts === false ? h('span', {}, t('standin')) : '');
  const screens = {
    start: startScreen,
    new: phraseScreen,
    locked: phraseScreen,
    open: openScreen,
    blocked: versionsScreen,
  };
  screen.className = state.session;
  screen.replaceChildren(...screens[state.session]());
  const first = screen.querySelector('[data-first]') ?? screen;
  first.focus();
}

function languageButton() {
  return button(t('language'), () => act(async () => {
    state = await call('language', { language: document.documentElement.lang === 'ru' ? 'en' : 'ru' });
    speak(state.language);
    clearFailure();
    say('');
    render();
    if (state.session === 'open') await loadList();
  }), { class: 'quiet', lang: t('language') === 'English' ? 'en' : 'ru' });
}

async function pick(isNew) {
  state = await call('pick', { new: isNew });
  enter();
}

function startScreen() {
  const recent = (state.recent ?? []).map((name, index) => h('li', {},
    button(name, () => act(async () => {
      state = await call('recent', { index });
      enter();
    }), { class: 'recent' }),
    button(t('forget_short'), () => act(async () => {
      state = await call('forget', { index });
      render();
    }), { class: 'quiet', 'aria-label': t('forget', { name }) })));
  return [
    h('header', {}, h('h1', {}, t('start_title')), languageButton()),
    h('div', { class: 'actions' },
      button(t('create_new'), () => act(() => pick(true)), { class: 'primary', 'data-first': true }),
      button(t('open_file'), () => act(() => pick(false)))),
    recent.length
      ? h('section', { 'aria-labelledby': 'recent' }, h('h2', { id: 'recent' }, t('recent')), h('ul', {}, recent))
      : h('p', { class: 'muted' }, t('start_empty')),
  ];
}

function phraseScreen() {
  const isNew = state.session === 'new';
  const { name, folder } = state.file;
  const submit = (event) => {
    event.preventDefault();
    const phrase = byId('phrase').value;
    if (isNew && phrase !== byId('again').value) {
      say(t('phrases_differ'));
      byId('again').select();
      return;
    }
    long(isNew ? 'creating' : 'opening', async () => {
      try {
        state = await call(isNew ? 'create' : 'unlock', { phrase });
      } finally {
        for (const input of screen.querySelectorAll('input')) input.value = '';
      }
      enter();
    }).then(() => byId('phrase')?.focus());
  };
  return [
    h('header', {},
      h('h1', {}, t(isNew ? 'new_title' : 'locked_title', { name })), languageButton()),
    h('p', { class: 'muted path' }, t('folder', { folder })),
    isNew ? h('p', {}, t('new_about')) : null,
    isNew ? h('p', {}, t('new_backup')) : null,
    h('form', { onsubmit: submit },
      field('phrase', t(isNew ? 'phrase_new' : 'phrase'), { type: 'password', required: true, 'data-first': true }),
      isNew ? field('again', t('phrase_again'), { type: 'password', required: true }) : null,
      h('div', { class: 'actions' },
        h('button', { type: 'submit', class: 'primary', tabindex: 0 }, t(isNew ? 'create' : 'unlock')),
        button(t('back'), () => act(async () => {
          state = await call('back');
          enter();
        })))),
  ].filter(Boolean);
}

// ---------------------------------------------------------------- entries

async function openList() {
  await loadList();
  screen.querySelector('#search')?.focus();
}

function openScreen() {
  const searching = h('div', { class: 'search' },
    h('label', { for: 'search' }, t('search')),
    h('input', {
      id: 'search', type: 'search', ...PLAIN, value: view.query, 'data-first': true,
      oninput: (event) => {
        view.query = event.target.value;
        act(loadList);
      },
      onkeydown: (event) => {
        if (event.key === 'ArrowDown') moveTo(event, screen.querySelector('#entries button'));
      },
    }));
  return [
    h('header', {},
      h('h1', {}, state.file.name),
      searching,
      state.read_only ? null : button(t('add'), startAdding, { class: 'primary', id: 'add' }),
      button(t('lock'), lock, { id: 'lock' }),
      languageButton()),
    state.read_only ? h('p', { class: 'note' }, t('read_only', { cause: t(state.read_only) })) : null,
    h('div', { class: 'columns' },
      h('nav', { id: 'groups', 'aria-label': t('groups') }, groupList()),
      h('section', { id: 'entries', 'aria-label': t('entries') }),
      h('section', { id: 'card' }, card())),
  ].filter(Boolean);
}

function groupName(group) {
  return group.bin ? t('bin') : group.name || t('untitled');
}

function groupList() {
  const choose = (id) => () => act(async () => {
    view.group = id;
    view.selected = null;
    view.entry = null;
    byId('groups').replaceChildren(groupList());
    byId('card').replaceChildren(...card());
    await loadList();
    byId('groups').querySelector('[aria-current]').focus();
  });
  const row = (id, name, depth) => {
    const item = h('li', {}, button(name, choose(id), { 'aria-current': view.group === id ? 'true' : null }));
    item.classList.add(`depth-${Math.min(depth, 6)}`);
    return item;
  };
  const rows = [row(null, t('all'), 0)];
  const add = (parent, depth) => {
    const children = state.groups.filter((group) => group.parent === parent);
    children.sort((one, two) => one.bin - two.bin || groupName(one).localeCompare(groupName(two)));
    for (const group of children) {
      rows.push(row(group.id, groupName(group), depth));
      add(group.id, depth + 1);
    }
  };
  // The root itself is a row only if it is not all there is.
  add(state.root, 0);
  return h('ul', { onkeydown: arrows }, rows);
}

let listing = 0;

async function loadList() {
  const own = ++listing;
  const list = await call('list', { group: view.group, query: view.query });
  // A later question may have been answered first.
  if (own !== listing || state.session !== 'open') return;
  view.list = list;
  drawList();
}

function drawList() {
  const { rows, total } = view.list;
  const items = rows.map(({ id }) => h('li', {},
    button('', () => act(() => select(id)), { 'data-id': id, 'aria-current': view.selected === id ? 'true' : null })));
  items.forEach((item, index) => {
    const { title, username, url } = rows[index];
    item.firstChild.append(
      h('span', { class: 'title' }, title || t('untitled')),
      h('span', { class: 'under' }, username || url));
  });
  byId('entries')?.replaceChildren(
    rows.length
      ? h('ul', { onkeydown: arrows }, items)
      : h('p', { class: 'muted' }, t(view.query ? 'none_found' : 'none')),
    total > rows.length ? h('p', { class: 'muted' }, t('more', { shown: rows.length, total })) : '');
}

function moveTo(event, target) {
  if (!target) return;
  event.preventDefault();
  target.focus();
}

/** Up and down go through a list, as in other programs. */
function arrows(event) {
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  if (!step) return;
  const buttons = [...event.currentTarget.querySelectorAll('button')];
  const next = buttons[buttons.indexOf(document.activeElement) + step];
  if (next) moveTo(event, next);
  else if (step < 0) moveTo(event, byId('search'));
}

async function select(id, keepFocus = false) {
  const entry = await call('entry', { id });
  view.selected = id;
  view.entry = entry;
  view.editor = null;
  for (const row of screen.querySelectorAll('#entries [data-id]')) {
    if (row.dataset.id === id) row.setAttribute('aria-current', 'true');
    else row.removeAttribute('aria-current');
  }
  drawCard();
  if (!keepFocus) byId('entry-title')?.focus();
}

function drawCard() {
  byId('card')?.replaceChildren(...card());
  const editing = Boolean(view.editor);
  for (const part of [byId('groups'), byId('entries'), screen.querySelector('header')]) {
    if (part) part.inert = editing;
  }
}

function fieldName(name) {
  return FIELDS.includes(name) ? t(name) : name;
}

function card() {
  if (view.editor) return editor();
  const { entry } = view;
  if (!entry) return [h('p', { class: 'muted' }, t('pick_entry'))];
  const value = (name) => entry.fields.find((one) => one.name === name)?.value;
  const time = new Date(entry.modified * 1000).toLocaleString(document.documentElement.lang);
  const rows = entry.fields.filter(({ name }) => name !== 'Title').map((one) => {
    const label = fieldName(one.name);
    const named = (action) => ({ 'aria-label': t('of_field', { action: t(action), field: label }) });
    const shown = h('span', { class: one.protected ? 'secret' : 'value', 'data-value': one.name },
      one.protected ? '••••••••' : one.value || t('empty'));
    if (one.protected) shown.setAttribute('aria-label', t('hidden'));
    else if (!one.value) shown.classList.add('muted');
    const show = one.protected
      ? button(t('show'), () => act(() => reveal(one.name, shown, show)), { 'data-show': one.name, ...named('show') })
      : null;
    const copy = one.protected || one.value
      ? button(t('copy'), () => act(async () => {
        const seconds = await call('copy', { id: entry.id, field: one.name });
        state.clipboard = true;
        say(t('copied', { field: label, seconds }));
      }), { 'data-copy': one.name, ...named('copy') })
      : null;
    return h('div', { class: 'row' }, h('dt', {}, label), h('dd', {}, shown), h('div', { class: 'tools' }, show, copy));
  });
  return [
    h('h2', { id: 'entry-title', tabindex: -1 }, value('Title') || t('untitled')),
    h('dl', {}, rows),
    entry.attachments.length ? h('p', { class: 'muted' }, t('attachments', { names: entry.attachments.join(', ') })) : null,
    h('p', { class: 'muted' }, t('modified', { time })),
    entry.in_bin ? h('p', { class: 'muted' }, t('in_bin')) : null,
    entry.in_bin || state.read_only ? null : h('div', { class: 'actions', id: 'entry-actions' },
      button(t('edit'), startEditing, { id: 'edit' }),
      button(t('remove'), askRemoval, { id: 'remove' })),
  ].filter(Boolean);
}

async function reveal(name, shown, show) {
  if (shown.dataset.open) return conceal(shown, show);
  const value = await call('reveal', { id: view.entry.id, field: name });
  if (!shown.isConnected) return;
  shown.textContent = value || t('empty');
  shown.dataset.open = 'yes';
  shown.removeAttribute('aria-label');
  show.textContent = t('hide');
  show.setAttribute('aria-label', t('of_field', { action: t('hide'), field: fieldName(name) }));
}

function conceal(shown, show) {
  shown.textContent = '••••••••';
  delete shown.dataset.open;
  shown.setAttribute('aria-label', t('hidden'));
  show.textContent = t('show');
  show.setAttribute('aria-label', t('of_field', { action: t('show'), field: fieldName(shown.dataset.value) }));
}

function concealAll() {
  for (const shown of screen.querySelectorAll('[data-open]')) {
    conceal(shown, shown.closest('.row').querySelector('[data-show]'));
  }
  const password = byId('Password');
  if (password) {
    password.type = 'password';
    byId('show-password').textContent = t('show');
  }
}

function askRemoval() {
  const { id } = view.entry;
  byId('entry-actions').replaceChildren(
    h('p', { role: 'alert' }, t('remove_ask')),
    button(t('remove_yes'), () => long('saving', async () => {
      state = await edit('remove', { id });
      view.selected = null;
      view.entry = null;
      drawCard();
      await loadList();
      say(t('removed'));
      byId('search').focus();
    }), { class: 'primary', id: 'remove-yes' }),
    button(t('cancel'), () => {
      drawCard();
      byId('remove').focus();
    }));
  byId('remove-yes').focus();
}

// ---------------------------------------------------------------- editor

function startAdding() {
  view.selected = null;
  view.entry = null;
  view.editor = { id: null, values: {}, before: {} };
  drawCard();
  drawList();
  byId('Title').focus();
}

function startEditing() {
  const values = {};
  for (const name of FIELDS) {
    values[name] = view.entry.fields.find((one) => one.name === name)?.value ?? '';
  }
  view.editor = { id: view.entry.id, values, before: { ...values }, clear: false };
  drawCard();
  byId('Title').focus();
}

/** The names of the fields that differ from what the entry holds. */
function changed() {
  const { values, before, id, clear } = view.editor;
  // A text area turns every line end into \n.
  const same = (one, two) => (one ?? '').replace(/\r\n?/g, '\n') === (two ?? '').replace(/\r\n?/g, '\n');
  const names = FIELDS.filter((name) => !same(values[name], before[name]));
  if (id && clear && !values.Password) names.push('Password');
  return names;
}

function editor() {
  const { editor: draft } = view;
  const input = (name, attributes, tag) => field(name, t(name), {
    ...attributes,
    value: draft.values[name] ?? '',
    oninput: (event) => { draft.values[name] = event.target.value; },
  }, tag);
  const showing = button(t('show'), () => {
    const password = byId('Password');
    const hidden = password.type === 'password';
    password.type = hidden ? 'text' : 'password';
    showing.textContent = t(hidden ? 'hide' : 'show');
  }, { id: 'show-password', 'aria-label': t('of_field', { action: `${t('show')} / ${t('hide')}`, field: t('Password') }) });
  const kind = (name) => h('label', { class: 'check' },
    h('input', { type: 'checkbox', id: `with-${name}`, checked: true }), t(name));
  const make = () => act(async () => {
    const recipe = { length: Number(byId('length').value) || 0 };
    for (const name of ['lower', 'upper', 'digits', 'symbols']) recipe[name] = byId(`with-${name}`).checked;
    const password = await call('generate', recipe);
    draft.values.Password = password;
    byId('Password').value = password;
    byId('Password').type = 'text';
    showing.textContent = t('hide');
  });
  return [h('form', { id: 'editor', onsubmit: save },
    h('h2', {}, t(draft.id ? 'edit_title' : 'add')),
    input('Title', {}),
    input('UserName', {}),
    h('div', { class: 'password' },
      input('Password', { type: 'password', autocomplete: 'new-password', 'aria-describedby': draft.id ? 'unchanged' : null }),
      showing),
    draft.id ? h('p', { class: 'muted', id: 'unchanged' }, t('unchanged')) : null,
    draft.id ? h('label', { class: 'check' },
      h('input', { type: 'checkbox', id: 'clear', checked: draft.clear, onchange: (event) => { draft.clear = event.target.checked; } }),
      t('clear_password')) : null,
    h('fieldset', { class: 'generator' },
      h('legend', {}, t('generate')),
      h('label', { class: 'check' }, t('length'),
        h('input', { type: 'number', id: 'length', min: 8, max: 128, value: 20 })),
      kind('lower'), kind('upper'), kind('digits'), kind('symbols'),
      button(t('generate'), make, { id: 'generate' })),
    input('URL', {}),
    input('Notes', { rows: 6 }, 'textarea'),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', id: 'save', tabindex: 0 }, t('save')),
      button(t('cancel'), stopEditing, { id: 'cancel' })))];
}

function stopEditing() {
  const { id } = view.editor;
  view.editor = null;
  drawCard();
  (byId(id ? 'edit' : 'add') ?? byId('search'))?.focus();
}

function save(event) {
  event.preventDefault();
  const draft = view.editor;
  const names = changed();
  if (draft.id && !names.length) {
    say(t('no_changes'));
    return;
  }
  long('saving', async () => {
    const { values } = draft;
    const value = (name) => values[name] ?? '';
    const id = draft.id
      ? await edit('change', { id: draft.id, fields: names.map((name) => ({ name, value: value(name) })) })
      : await edit('add', {
        group: groupForNew(),
        title: value('Title'), username: value('UserName'), password: value('Password'),
        url: value('URL'), notes: value('Notes'),
      });
    view.editor = null;
    await loadList();
    await select(id);
    // Only here has the store confirmed the new version.
    say(t('saved'));
  });
}

/** The chosen group, but never the recycle bin. */
function groupForNew() {
  const group = state.groups.find((one) => one.id === view.group);
  return group && !group.bin ? group.id : state.root;
}

// ---------------------------------------------------------------- versions

async function loadVersions() {
  view.versions = await call('versions');
  render();
}

function versionsScreen() {
  const rows = (view.versions ?? []).map((version) => {
    const name = version.on_disk && version.accepted ? 'version_both'
      : version.accepted ? 'version_accepted'
        : version.on_disk ? 'version_disk' : 'version_other';
    return h('li', { class: 'version' },
      h('h2', {}, t(name)),
      version.accepted || version.added === undefined ? null : h('p', {}, t('version_differs', version)),
      version.opens
        ? button(t('version_choose'), () => long('saving', async () => {
          try {
            state = await call('decide', { version: version.id });
          } catch (error) {
            await loadVersions().catch(() => {});
            throw error;
          }
          await enter();
          if (view.editor) drawCard();
          say(t('version_done'));
        }), { 'data-version': name, 'aria-label': `${t('version_choose')}: ${t(name)}` })
        : h('p', { class: 'muted' }, t('version_closed')));
  });
  return [
    h('header', {}, h('h1', {}, t('versions_title', { name: state.file.name })), button(t('lock'), lock, { id: 'lock' })),
    h('p', {}, t('versions_about')),
    view.editor ? h('p', { class: 'note' }, t('versions_draft')) : null,
    h('ul', {}, rows),
  ].filter(Boolean);
}

// ---------------------------------------------------------------- locking

/** Forget everything from the database before anything else happens. */
function forget() {
  view = fresh();
  listing += 1;
  screen.replaceChildren();
  clearFailure();
}

function lock() {
  return act(async () => {
    const next = await call('lock');
    forget();
    state = next;
    render();
    say(t('locked_now'));
  });
}

/** The program has locked by itself, or something else has changed. */
async function poll() {
  if (working) return;
  const next = await call('state').catch(() => null);
  if (!next || working || next.session === 'working') return;
  if (state.clipboard && !next.clipboard) say(t('cleared'));
  state.clipboard = next.clipboard;
  if (next.session === state.session) return;
  if (next.session === 'locked') {
    forget();
    state = next;
    render();
    say(t('locked_now'));
  } else {
    state = next;
    enter();
  }
}

window.pepperVaultLocked = poll;

async function pollAlways() {
  await poll();
  setTimeout(pollAlways, 1000);
}

let touched = 0;

/** The owner is here. The program counts the idle minutes. */
function touch() {
  if (working || state.session !== 'open' || Date.now() - touched < 5000) return;
  touched = Date.now();
  call('touch').catch(() => {});
}

for (const event of ['keydown', 'pointerdown', 'wheel']) {
  window.addEventListener(event, touch, { passive: true, capture: true });
}
window.addEventListener('blur', concealAll);
document.addEventListener('visibilitychange', () => { if (!document.hidden) poll(); });

window.addEventListener('keydown', (event) => {
  if (working || state.session !== 'open') return;
  const command = (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey;
  // By the place of the key, so that it works in the Russian layout too.
  if (command && event.code === 'KeyL') {
    event.preventDefault();
    lock();
  } else if (view.editor) {
    if (event.key !== 'Escape') return;
    if (changed().length) say(t('unsaved'));
    else stopEditing();
  } else if (command && event.code === 'KeyF') {
    event.preventDefault();
    byId('search').select();
  } else if (command && event.code === 'KeyN' && !state.read_only) {
    event.preventDefault();
    startAdding();
  }
});

async function start() {
  const first = await call('state').catch(() => null);
  if (first && first.session !== 'working') state = first;
  const language = state.language ?? (navigator.language.startsWith('ru') ? 'ru' : 'en');
  speak(language);
  if (!state.language) await call('language', { language }).catch(() => {});
  enter();
  pollAlways();
}

start();
