// The page. It asks the program for everything and keeps only what it shows.
// When the database locks, the screen and the values in here are dropped.
import { speak, t, failureText } from './texts.js';
import { choiceScreen, copiesNote, startChoice } from './choose.js';
import { importScreen, openImport, startImport } from './import.js';
import { drawUpdate, startUpdates } from './update.js';
import { drawAgents, dropAgents, escapeAgents, startAgents } from './agents.js';
import { closeSafety, elsewhere, openSafety, reminders, safetyScreen } from './backup.js';

const FIELDS = ['Title', 'UserName', 'Password', 'URL', 'Notes'];
const byId = (id) => document.getElementById(id);
const screen = byId('screen');

let state = { session: 'start', recent: [] };
let view = fresh();
let working = false;
/** Counts the sessions that the page has shown. */
let shownSession = 0;
/** The state that the screen was drawn for. Null if it was dropped since. */
let drawn = null;
/** What to say if the database is locked before a confirmed change is shown. */
let confirmed = null;
/** What gets the focus when a long action ends: nothing can take it before. */
let aim = null;

/** What the owner looks at. Everything from a database is in here. */
function fresh() {
  return { group: null, query: '', selected: null, entry: null, editor: null, list: null, versions: null, choosing: null, history: null, importing: null, safety: null };
}

// ---------------------------------------------------------------- program

class Refused extends Error {
  constructor(failure) {
    super(failure.code);
    this.failure = failure;
  }
}

/** The answer to a question of a session that is over. It may be a failure. */
class Late extends Error {
  constructor(failure) {
    super('late');
    this.failure = failure;
  }
}

/** These open a database. The program refuses them if the system has locked
 *  since the page last heard from it. */
const OPENING = ['create', 'unlock', 'decide', 'choice_write'];

/** Every question to the program. An answer that comes after the database was
 *  locked or replaced is dropped here, before anybody can keep it. */
async function call(op, values = {}) {
  const asked = shownSession;
  if (OPENING.includes(op)) values = { ...values, locks: state.locks };
  let answer;
  try {
    answer = await window.__TAURI__.core.invoke('call', { request: { op, ...values } });
  } catch {
    answer = { failure: { code: 'lost', saved: 'no', detail: '' } };
  }
  if (asked !== shownSession) throw new Late(answer.failure);
  if (answer.failure) throw new Refused(answer.failure);
  return answer.ok;
}

/** Run an action of the owner and show how it failed. */
async function act(action, keepFailure = false, lasting = false) {
  if (!keepFailure) clearFailure();
  if (lasting || !working) confirmed = null;
  try {
    await action();
  } catch (error) {
    if (!(error instanceof Refused || error instanceof Late)) throw error;
    // Who has dropped the screen draws the next one, but not while this works.
    if (error instanceof Late && !lasting) return;
    await refresh();
    const { failure } = error;
    // The system or the idle minutes have locked in the middle of this. That is
    // no failure, unless it came before a change that is lost now.
    if (!failure || (failure.code === 'not_open' && state.session === 'locked' && !failure.lost)) {
      say(t(confirmed ?? 'locked_now'));
    } else showFailure(failure);
  }
}

const HELD = ['screen', 'update', 'agents'];

/** From here on the page takes no input, until the answer to this is called.
 *  No answer if something works already. */
function hold() {
  if (working) return null;
  working = true;
  for (const part of HELD) byId(part).inert = true;
  document.body.classList.add('working');
  return () => {
    working = false;
    for (const part of HELD) byId(part).inert = false;
    if (aim?.isConnected) aim.focus();
    aim = null;
    document.body.classList.remove('working');
  };
}

/** An action that takes seconds. Nothing else can be started meanwhile. */
async function long(text, action, keepFailure = false) {
  const release = hold();
  if (!release) return;
  say(t(text), true);
  try {
    await act(action, keepFailure, true);
  } finally {
    release();
    if (byId('status').dataset.lasting) say('');
  }
  if (state.session === 'blocked' && !view.versions) await compare();
}

/** What failed before stays on the screen: it is why the owner is here. */
function compare() {
  // Not empty, so that a comparison that has failed does not start again by itself.
  Object.assign(view, { versions: { rows: [], problems: [], copies: [] }, choosing: null });
  return long('comparing', loadVersions, true);
}

async function refresh() {
  let next;
  // An event can come once more while this asks.
  do next = await call('state').catch((error) => error); while (next instanceof Late);
  if (next instanceof Error || next.session === 'working') return;
  state = next;
  if (state.session !== drawn) enter();
}

/** Another session state: drop what belonged to the former one. */
function enter() {
  const draft = state.session === 'blocked' || state.session === 'open' ? view.editor : null;
  shownSession += 1;
  view = fresh();
  view.editor = draft;
  render();
  // An import waits while the owner chooses a version.
  if (state.session === 'open') return act(state.importing ? openImport : openList);
  // An action that is still running does it when it ends.
  if (state.session === 'blocked' && !working) return compare();
}

// ---------------------------------------------------------------- elements

/** Ends every action of the elements on the screen. */
let actions = new AbortController();

/** Text only ever becomes a text node: nothing from a database is markup. */
function h(tag, attributes = {}, ...children) {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    if (value === null || value === undefined || value === false) continue;
    if (name.startsWith('on')) element.addEventListener(name.slice(2), value, { signal: actions.signal });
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

/** For how long a question takes no answer, in milliseconds: longer than the
 *  usual time between the clicks of a double click. */
const PAUSE = 700;
/** The timers of these moments. Each holds its answer with all it knows, so a
 *  lock ends them: a computer that falls asleep would keep them. */
const pauses = new Set();

/** The answer to a question. It needs a gesture of its own, wherever it comes to
 *  lie: not the rest of a multiple click, and nothing that began before the first
 *  moment of the question was over. It can have the focus meanwhile. */
function answerButton(text, action, attributes) {
  const from = performance.now() + PAUSE;
  /** The presses on this button, by the key or the pointer: when each began, and
   *  whether it has ended, so that its click is the next one. A click without any,
   *  as a screen reader makes it, counts by its own moment. */
  const presses = new Map();
  const answer = button(text, (event) => {
    // The Enter key clicks while it is down, the others when they are let go. It does
    // not count while another press is held, which could be an early one.
    const causes = [...presses.values()].filter((press) => press.over || presses.has('Enter'));
    const began = Math.min(event.timeStamp, ...causes.map((press) => press.began));
    for (const [name, press] of presses) if (press.over) presses.delete(name);
    if (event.detail <= 1 && began >= from) action();
  }, { class: 'primary', 'data-waiting': 'yes', ...attributes });
  // Next to a handler of the caller, and a lock ends these too.
  const { signal } = actions;
  /** The click comes right after the end of a press, or never. */
  const end = (name) => {
    const press = presses.get(name);
    if (!press) return;
    press.over = true;
    setTimeout(() => { if (presses.get(name) === press) presses.delete(name); }, 0);
  };
  answer.addEventListener('pointerdown', (event) => {
    const press = { began: event.timeStamp, over: false };
    presses.set('pointer', press);
    const ended = new AbortController();
    const over = (last) => {
      if (last.pointerId !== event.pointerId) return;
      ended.abort();
      if (presses.get('pointer') !== press) return;
      // A finger is up some time before its click. Elsewhere there is no click.
      if (last.type === 'pointerup' && answer.contains(last.target)) press.over = true;
      else presses.delete('pointer');
    };
    for (const name of ['pointerup', 'pointercancel']) {
      window.addEventListener(name, over, { signal: AbortSignal.any([signal, ended.signal]), capture: true });
    }
  }, { signal });
  answer.addEventListener('keydown', (event) => {
    if (![' ', 'Enter'].includes(event.key)) return;
    // A key that was down before it came here is older than anybody knows.
    if (!event.repeat) presses.set(event.key, { began: event.timeStamp, over: false });
    else if (!presses.has(event.key)) presses.set(event.key, { began: 0, over: false });
  }, { signal });
  answer.addEventListener('keyup', (event) => end(event.key), { signal });
  // Its keys do nothing here any more, and nobody hears of their end.
  answer.addEventListener('blur', () => {
    for (const key of [' ', 'Enter']) presses.delete(key);
  }, { signal });
  const pause = setTimeout(() => {
    pauses.delete(pause);
    answer.removeAttribute('data-waiting');
  }, PAUSE + 20);
  pauses.add(pause);
  return answer;
}

/** No input of this page is remembered, corrected or suggested. */
const PLAIN = { autocomplete: 'off', autocorrect: 'off', autocapitalize: 'off', spellcheck: 'false' };

function field(id, label, attributes = {}, tag = 'input') {
  return h('div', { class: 'field' },
    h('label', { for: id }, label),
    h(tag, { id, ...PLAIN, ...attributes }));
}

function focus(element) {
  if (screen.inert) aim = element;
  else element?.focus();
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

function showFailure({ code, saved, detail, edit, file, left, opens }) {
  // After a change of the phrase the first thing to know is which one opens the file.
  const known = file ? `${file} ` : opens ? `${t(`opens_${opens}`)} `
    : edit || saved !== 'no' ? t(`saved_${saved}`) + ' ' : '';
  byId('failure').replaceChildren(
    h('p', {}, known + failureText(code, { detail: code === 'agents_value' ? settingName(detail) : detail, name: left })),
    detail ? h('details', {}, h('summary', { tabindex: 0 }, t('details')), h('code', {}, detail)) : '',
    button(t('close'), clearFailure));
}

/** The page itself has refused something. */
function warn(text) {
  byId('failure').replaceChildren(h('p', {}, text), button(t('close'), clearFailure));
}

/** A change of the file. Whether it was made is told even if the database was
 *  locked meanwhile: `done` says so. */
async function change(op, values, done) {
  try {
    const answer = await call(op, values);
    confirmed = done;
    return answer;
  } catch (error) {
    if (error.failure) error.failure.lost = true;
    else confirmed = done;
    throw error;
  }
}

/** A change of an entry or a group: its failure says whether it was saved. */
async function edit(op, values) {
  try {
    return await change(op, values, 'saved_locked');
  } catch (error) {
    if (error.failure) error.failure.edit = true;
    throw error;
  }
}

// ---------------------------------------------------------------- screens

function render() {
  byId('preview').replaceChildren(h('strong', {}, t('preview')));
  drawUpdate();
  drawAgents();
  const screens = {
    start: startScreen,
    new: phraseScreen,
    locked: phraseScreen,
    open: openScreen,
    blocked: versionsScreen,
    adrift: adriftScreen,
  };
  drawn = state.session;
  const over = drawn !== 'open' ? null : ['importing', 'history', 'safety'].find((name) => view[name]);
  const overs = { importing: importScreen, history: historyScreen, safety: safetyScreen };
  screen.className = over === 'importing' ? 'import' : over ?? drawn;
  screen.replaceChildren(...(overs[over] ?? screens[drawn])());
  if (view.editor) drawCard();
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
  }), { id: 'language', class: 'quiet', lang: t('language') === 'English' ? 'en' : 'ru' });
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
    elsewhere(),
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
      if (state.session === 'locked') say(t('locked_now'));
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
  byId(!view.editor ? 'search' : view.editor.grouping ? 'group-name' : 'Title')?.focus();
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
      state.read_only ? null : button(t('import'), startImport, { id: 'import' }),
      button(t('history'), () => long('looking', openHistory), { id: 'history' }),
      button(t('safety'), () => openSafety(), { id: 'safety' }),
      button(t('lock'), lock, { id: 'lock' }),
      languageButton()),
    state.read_only ? h('p', { class: 'note' }, t('read_only', { cause: t(state.read_only) })) : null,
    reminders(),
    h('div', { class: 'columns' },
      h('nav', { id: 'groups', 'aria-label': t('groups') }, groupPane()),
      h('section', { id: 'entries', 'aria-label': t('entries') }),
      h('section', { id: 'card' }, card())),
  ].filter(Boolean);
}

function groupName(group) {
  return group.bin ? t('bin') : group.name || t('untitled');
}

const groupById = (id) => state.groups?.find((one) => one.id === id);

/** The group and those that hold it, the outermost first, without the root. */
function trail(id) {
  const found = [];
  for (let group = groupById(id); group?.parent; group = groupById(group.parent)) found.unshift(group);
  return found;
}

const inBin = (id) => trail(id).some((group) => group.bin);
const groupPath = (id) => trail(id).map(groupName).join(' / ') || t('root');
/** This group, but never the recycle bin or a group in it. */
const takingGroup = (id) => (groupById(id) && !inBin(id) ? id : state.root);

function groupPane() {
  const chosen = groupById(view.group);
  return [groupList(), state.read_only ? null : h('div', { class: 'actions' },
    inBin(view.group) ? null : button(t('group_add'), () => editGroup(null), { id: 'add-group' }),
    chosen?.parent && !chosen.bin ? button(t('group_rename'), () => editGroup(chosen), { id: 'edit-group' }) : null)]
    .filter(Boolean);
}

function drawGroups() {
  byId('groups')?.replaceChildren(...groupPane());
}

function groupList() {
  const choose = (id) => () => act(async () => {
    view.group = id;
    view.selected = null;
    view.entry = null;
    drawGroups();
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
      h('span', { class: 'title' }, title === null ? t('title_hidden') : title || t('untitled')),
      h('span', { class: 'under' }, (username ?? t('hidden')) || (url ?? t('hidden'))));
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
  if (!keepFocus) focus(byId('entry-title'));
}

function drawCard() {
  byId('card')?.replaceChildren(...card());
  const editing = Boolean(view.editor);
  if (editing) {
    drawPassword();
    for (const name of FIELDS) if (name !== 'Password') drawSecret(name);
  }
  // Locking stays possible at any time.
  for (const part of [byId('groups'), byId('entries'), byId('add'), byId('import'), byId('history'), byId('safety'), byId('reminders'), byId('language'), screen.querySelector('.search')]) {
    if (part) part.inert = editing;
  }
}

/** A setting as the file on the server has it. One of them has another name in the entry. */
const settingName = (name) => (name === 'URL' ? t('setting_url') : name);

function fieldName(name) {
  if (FIELDS.includes(name)) return t(name);
  // The import hides a login or an address with a password in it.
  const covered = name.endsWith(' (hidden)') ? name.slice(0, -9) : '';
  return ['Title', 'UserName', 'URL'].includes(covered) ? t('name_hidden', { name: t(covered) }) : name;
}

/** A field that goes to a server as a setting. `URL` belongs to the entry itself. */
const isSetting = (name) => /^[A-Z_][A-Z0-9_]*$/.test(name) && name !== 'URL';

function card() {
  if (view.editor) return editor();
  const { entry } = view;
  if (!entry) return [h('p', { class: 'muted' }, t('pick_entry'))];
  const title = entry.fields.find(({ name }) => name === 'Title');
  const time = new Date(entry.modified * 1000).toLocaleString(document.documentElement.lang);
  const rows = entry.fields.filter((one) => one !== title || one.secret).map((one) => {
    const label = fieldName(one.name);
    const named = (action) => ({ 'aria-label': t('of_field', { action: t(action), field: label }) });
    const shown = h('span', { class: one.secret ? 'secret' : 'value', 'data-value': one.name },
      one.secret ? '••••••••' : one.value || t('empty'));
    if (one.secret) shown.setAttribute('aria-label', t('hidden'));
    else if (!one.value) shown.classList.add('muted');
    const show = one.secret
      ? button(t('show'), () => act(() => reveal(one.name, shown, show)), { 'data-show': one.name, ...named('show') })
      : null;
    const copy = one.secret || one.value
      ? button(t('copy'), () => act(async () => {
        copied(label, await call('copy', { id: entry.id, field: one.name }));
      }), { 'data-copy': one.name, ...named('copy') })
      : null;
    const remove = isSetting(one.name) && !entry.in_bin && !state.read_only
      ? button(t('setting_remove'), () => askSettingAway(one.name), { 'data-setting-remove': one.name, ...named('setting_remove') })
      : null;
    return h('div', { class: 'row' }, h('dt', {}, label), h('dd', {}, shown), h('div', { class: 'tools' }, show, copy, remove));
  });
  return [
    h('h2', { id: 'entry-title', tabindex: -1 }, title?.secret ? t('title_hidden') : title?.value || t('untitled')),
    h('dl', {}, rows),
    entry.attachments.length ? h('p', { class: 'muted' }, t('attachments', { names: entry.attachments.join(', ') })) : null,
    entry.modified ? h('p', { class: 'muted' }, t('modified', { time })) : null,
    h('p', { class: 'muted', id: 'entry-group' }, entry.in_bin ? t('in_bin') : t('in_group', { group: groupPath(entry.group) })),
    state.read_only ? null : h('div', { class: 'actions', id: 'entry-actions' }, entry.in_bin
      ? [button(t('return'), () => askGroup('return'), { id: 'return' }), button(t('purge'), askPurge, { id: 'purge' })]
      : [button(t('edit'), startEditing, { id: 'edit' }), button(t('setting'), askSetting, { id: 'setting' }), button(t('move'), () => askGroup('move'), { id: 'move' }),
        button(t('remove'), askRemoval, { id: 'remove' })]),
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
  view.importing?.open.clear();
  const draft = view.editor;
  if (!draft) return;
  if (draft.shown) {
    draft.shown = false;
    drawPassword();
  }
  for (const name of [...draft.open]) {
    draft.open.delete(name);
    drawSecret(name);
  }
}

// ---------------------------------------------------------------- clipboard

function copied(label, seconds) {
  state.clipboard = true;
  say(t('copied', { field: label, seconds }));
}

/** The part of a secret that is selected: in the editor or on the card. */
function selectedSecret(target) {
  if (target.dataset?.secret) {
    const { selectionStart: from, selectionEnd: to } = target;
    return from === to ? null : { input: target, name: target.id, from, to, text: target.value.slice(from, to) };
  }
  const selection = getSelection();
  if (selection.isCollapsed || !selection.rangeCount) return null;
  const range = selection.getRangeAt(0);
  const inside = [...screen.querySelectorAll('[data-open]')].find((shown) => {
    if (!range.intersectsNode(shown)) return false;
    const part = document.createRange();
    part.selectNodeContents(shown);
    if (range.compareBoundaryPoints(Range.START_TO_START, part) > 0) part.setStart(range.startContainer, range.startOffset);
    if (range.compareBoundaryPoints(Range.END_TO_END, part) < 0) part.setEnd(range.endContainer, range.endOffset);
    return part.toString() !== '';
  });
  return inside ? { name: inside.dataset.value, text: selection.toString() } : null;
}

/** Copying and cutting by the keys or a menu: a secret takes the same way as
 *  with the button, so that it leaves the clipboard again. */
function copySelected(event) {
  const secret = selectedSecret(event.target);
  if (!secret) return;
  event.preventDefault();
  const { input, name, from, to, text } = secret;
  act(async () => {
    // A browser may empty the clipboard at the end of a refused copy. Wait for
    // that, or it could take the value of the program with it.
    await new Promise((resolve) => setTimeout(resolve, 0));
    copied(fieldName(name), await call('copy_shown', { text }));
    if (event.type !== 'cut' || !input?.isConnected || input.value.slice(from, to) !== text) return;
    input.setRangeText('', from, to, 'end');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

document.addEventListener('copy', copySelected, true);
document.addEventListener('cut', copySelected, true);
document.addEventListener('dragstart', (event) => {
  if (selectedSecret(event.target)) event.preventDefault();
}, true);
// The menu of the system also looks a selection up or searches the web for it.
document.addEventListener('contextmenu', (event) => {
  const onShown = event.target.closest?.('[data-open]')
    || (event.target.dataset?.secret === 'shown' && event.target.value);
  if (!onShown && !selectedSecret(event.target)) return;
  event.preventDefault();
  say(t('menu_secret'));
}, true);

const lines = (text) => (text ?? '').replace(/\r\n?/g, '\n');

/** An input of one line would silently join several. The password takes them,
 *  every other input refuses. */
function takeLines(event) {
  const input = event.target;
  if (!(input instanceof HTMLInputElement)) return;
  const text = lines((event.clipboardData ?? event.dataTransfer)?.getData('text/plain'));
  if (input.readOnly && text) {
    event.preventDefault();
    warn(t('show_first', { field: input.labels[0].textContent }));
  } else if (text.includes('\n')) {
    event.preventDefault();
    if (input.id !== 'Password' || event.type !== 'paste') {
      warn(t('one_line', { field: input.labels[0].textContent }));
      return;
    }
    clearFailure();
    const value = input.value.slice(0, input.selectionStart) + text + input.value.slice(input.selectionEnd);
    view.editor.values.Password = value;
    drawPassword();
    say(t('pasted_lines', { count: value.split('\n').length }));
  }
}

document.addEventListener('paste', takeLines, true);
document.addEventListener('drop', takeLines, true);

/** Ask in the place of the buttons before the action of this name begins. */
function ask(name, content, action, first = `${name}-yes`) {
  byId('entry-actions').replaceChildren(...content,
    answerButton(t(`${name}_yes`), action, { id: `${name}-yes` }),
    button(t('cancel'), () => {
      drawCard();
      byId(name)?.focus();
    }, { id: 'ask-cancel' }));
  byId(first).focus();
}

const changeSetting = (op, values) => long('saving', async () => {
  const { id } = view.entry;
  await edit(op, { id, ...values });
  await loadList();
  await select(id);
  say(t('saved'));
});

/** A field for the settings of a server: any name of that form. */
function askSetting() {
  const submit = (event) => {
    event.preventDefault();
    changeSetting('set_setting', { name: byId('setting-name').value.trim(), value: byId('setting-value').value });
  };
  byId('entry-actions').replaceChildren(h('form', { onsubmit: submit },
    field('setting-name', t('setting_name'), { required: true, maxlength: 200 }),
    field('setting-value', t('setting_value'), { type: 'password', autocomplete: 'new-password' }),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', id: 'setting-yes', tabindex: 0 }, t('setting_yes')),
      button(t('cancel'), () => {
        drawCard();
        byId('setting').focus();
      }, { id: 'ask-cancel' }))));
  byId('setting-name').focus();
}

function askSettingAway(name) {
  ask('setting_remove', [h('p', { role: 'alert' }, t('setting_remove_ask', { name }))],
    () => changeSetting('remove_setting', { name }), 'ask-cancel');
}

/** The entry leaves the list and the card. */
function askAway(name, done, first) {
  const { id } = view.entry;
  ask(name, [h('p', { role: 'alert' }, t(`${name}_ask`))], () => long('saving', async () => {
    state = await edit(name, { id });
    view.selected = null;
    view.entry = null;
    drawCard();
    await loadList();
    say(t(done));
    focus(byId('search'));
  }), first);
}

const askRemoval = () => askAway('remove', 'removed');
/** There is no way back from this one, so the focus is not on it. */
const askPurge = () => askAway('purge', 'purged', 'ask-cancel');

/** Move an entry, out of the recycle bin too. Its former group is offered,
 *  and without one the owner chooses. */
function askGroup(name) {
  const { id, group, former } = view.entry;
  const targets = state.groups.filter((one) => one.id !== group && !inBin(one.id))
    .map((one) => ({ id: one.id, path: groupPath(one.id), root: one.id === state.root }))
    .sort((one, two) => two.root - one.root || one.path.localeCompare(two.path));
  if (!targets.length) {
    say(t('no_other_group'));
    return;
  }
  const offered = former ?? (targets.length === 1 ? targets[0].id : null);
  const option = (value, text, attributes = {}) => h('option', { value, selected: value === (offered ?? ''), ...attributes }, text);
  const about = name === 'move' ? null : t(former ? 'return_former' : 'return_choose');
  ask(name, [
    about ? h('p', { id: 'return-about' }, about) : null,
    h('label', { for: 'target' }, t('to_group')),
    h('select', { id: 'target', 'aria-describedby': about ? 'return-about' : null },
      option('', t('choose_group'), { disabled: true }),
      targets.map((one) => option(one.id, one.path))),
  ].filter(Boolean), () => {
    const target = byId('target').value;
    if (!target) {
      say(t('choose_group'));
      byId('target').focus();
      return;
    }
    long('saving', async () => {
      state = await edit('move', { id, group: target });
      await loadList();
      await select(id);
      say(t(name === 'move' ? 'moved' : 'returned', { group: groupPath(target) }));
    });
  }, 'target');
}

// ---------------------------------------------------------------- editor

function startAdding() {
  view.selected = null;
  view.entry = null;
  view.editor = { id: null, group: takingGroup(view.group), values: {}, before: {}, marks: {}, shown: false, open: new Set() };
  drawCard();
  drawList();
  byId('Title').focus();
}

/** What the form shows of an entry. For a secret the value is null: the page
 *  does not hold it, which is not the same as an empty field. Its mark tells
 *  only whether it has changed. */
function formValues(entry) {
  const find = (name) => entry.fields.find((one) => one.name === name);
  return {
    values: Object.fromEntries(FIELDS.map((name) => [name, find(name) ? find(name).value : ''])),
    marks: Object.fromEntries(FIELDS.map((name) => [name, find(name)?.mark ?? null])),
    guarded: new Set(FIELDS.filter((name) => find(name)?.protected)),
  };
}

function startEditing() {
  const { values, marks, guarded } = formValues(view.entry);
  view.editor = { id: view.entry.id, values, before: { ...values }, marks, guarded, covered: new Set(), clear: false, shown: false, open: new Set() };
  drawCard();
  byId('Title').focus();
}

/** The names of the fields that the owner has changed. */
function changed() {
  const { values, before, id, clear, grouping } = view.editor;
  if (grouping) return lines(values.name) === lines(before.name) ? [] : ['name'];
  const names = FIELDS.filter((name) => {
    // Only a value that was shown can be here, an empty one too.
    if (name !== 'Password' && before[name] === null) return values[name] !== null;
    return lines(values[name]) !== lines(before[name]);
  });
  if (id && clear && !values.Password) names.push('Password');
  return names;
}

/** Another version is the database now: the form shows its entry, with only
 *  the changes of the owner on top. */
async function rebase() {
  const draft = view.editor;
  if (draft?.grouping) return rebaseGroup(draft);
  if (!draft?.id) return;
  const own = changed();
  let entry;
  try {
    entry = await call('entry', { id: draft.id });
  } catch (error) {
    if (!(error instanceof Refused) || error.failure.code !== 'not_found') throw error;
    draft.notes = [t('rebased_gone')];
    return;
  }
  const { values, marks, guarded } = formValues(entry);
  const both = own.filter((name) => marks[name] !== draft.marks[name]
    || (marks[name] === null && lines(values[name]) !== lines(draft.before[name]) && lines(values[name]) !== lines(draft.values[name])));
  // What was a secret in the form stays one, also if the chosen version does not
  // protect the field: the text of the owner is still the hidden one.
  const covered = new Set([...draft.covered].filter((name) => own.includes(name)));
  for (const name of own) if (draft.marks[name]) covered.add(name);
  // The program saves it with the protection that it had in the form.
  for (const name of own) if (draft.guarded.has(name)) guarded.add(name);
  draft.before = { ...values };
  for (const name of own) values[name] = draft.values[name];
  Object.assign(draft, { values, marks, guarded, covered, open: new Set(), shown: false });
  draft.notes = [t('rebased')];
  if (both.length) draft.notes.push(t('rebased_both', { fields: both.map(fieldName).join(', ') }));
}

/** Hidden, the password is an input of the system for passwords. Shown, it is
 *  a text area, since keys can have several lines. */
function drawPassword() {
  const draft = view.editor;
  const box = byId('password-box');
  // The versions are on the screen, and the form waits behind them.
  if (!box) return;
  const focused = document.activeElement?.id === 'Password';
  const value = draft.values.Password ?? '';
  const count = value.split('\n').length;
  const rows = (text) => Math.min(text.split('\n').length, 10);
  const attributes = {
    'data-secret': draft.shown ? 'shown' : 'hidden',
    'aria-describedby': draft.id ? 'unchanged' : null,
    oninput: (event) => {
      draft.values.Password = event.target.value;
      if (draft.shown) event.target.rows = rows(event.target.value);
    },
  };
  const input = draft.shown
    ? field('Password', t('Password'), {
      ...attributes,
      rows: rows(value),
      value,
      // Return saves, as in the other fields, until there are several lines.
      onkeydown: (event) => {
        if (event.key !== 'Enter' || event.shiftKey || event.isComposing || event.target.value.includes('\n')) return;
        event.preventDefault();
        byId('editor').requestSubmit();
      },
    }, 'textarea')
    : field('Password', t('Password'), {
      ...attributes,
      type: 'password',
      autocomplete: 'new-password',
      readonly: count > 1,
      placeholder: count > 1 ? t('many_lines', { count }) : null,
      value: count > 1 ? '' : value,
    });
  const action = t(draft.shown ? 'hide' : 'show');
  box.replaceChildren(input, button(action, () => {
    draft.shown = !draft.shown;
    drawPassword();
    byId('show-password').focus();
  }, { id: 'show-password', 'aria-label': t('of_field', { action, field: t('Password') }) }));
  if (focused) byId('Password').focus();
}

/** An input for a value that the page holds. */
function plainInput(name, attributes = {}) {
  const draft = view.editor;
  const value = draft.values[name] ?? '';
  // Another program may have put several lines here: do not join them.
  const large = name === 'Notes' || /[\r\n]/.test(value);
  return field(name, t(name), {
    rows: name === 'Notes' ? 6 : null,
    ...attributes,
    value,
    oninput: (event) => { draft.values[name] = event.target.value; },
  }, large ? 'textarea' : 'input');
}

/** A secret other than the password. Hidden, it says so and takes no text:
 *  whoever adds to it or replaces it has seen what is there. */
function drawSecret(name) {
  const draft = view.editor;
  const box = byId(`${name}-box`);
  if (!box) return;
  const focused = document.activeElement?.id === name;
  const open = draft.open.has(name);
  const action = t(open ? 'hide' : 'show');
  const toggle = () => act(async () => {
    if (open) draft.open.delete(name);
    else {
      if (draft.values[name] === null) {
        const value = await call('reveal', { id: draft.id, field: name });
        if (view.editor !== draft || draft.values[name] !== null) return;
        draft.values[name] = value;
        draft.before[name] = value;
      }
      draft.open.add(name);
    }
    drawSecret(name);
    byId(`show-${name}`)?.focus();
  });
  box.replaceChildren(
    open ? plainInput(name, { 'data-secret': 'shown' })
      : field(name, t(name), { 'data-secret': 'hidden', readonly: true, placeholder: t('hidden_value') }),
    button(action, toggle, { id: `show-${name}`, 'aria-label': t('of_field', { action, field: t(name) }) }));
  if (focused) byId(name).focus();
}

function editor() {
  const { editor: draft } = view;
  if (draft.grouping) return groupEditor(draft);
  const input = (name) => (draft.marks[name] || draft.covered?.has(name) ? h('div', { class: 'password', id: `${name}-box` }) : plainInput(name));
  const kind = (name) => h('label', { class: 'check' },
    h('input', { type: 'checkbox', id: `with-${name}`, checked: true }), t(name));
  const make = () => act(async () => {
    const recipe = { length: Number(byId('length').value) || 0 };
    for (const name of ['lower', 'upper', 'digits', 'symbols']) recipe[name] = byId(`with-${name}`).checked;
    draft.values.Password = await call('generate', recipe);
    draft.shown = true;
    drawPassword();
  });
  return [h('form', { id: 'editor', onsubmit: save },
    h('h2', {}, t(draft.id ? 'edit_title' : 'add')),
    draft.id ? null : h('p', { class: 'muted' }, t('in_group', { group: groupPath(takingGroup(draft.group)) })),
    (draft.notes ?? []).map((note) => h('p', { class: 'note' }, note)),
    input('Title'),
    input('UserName'),
    h('div', { class: 'password', id: 'password-box' }),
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
    input('URL'),
    input('Notes'),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', id: 'save', tabindex: 0 }, t('save')),
      button(t('cancel'), stopEditing, { id: 'cancel' })))];
}

function stopEditing() {
  const { id, grouping } = view.editor;
  view.editor = null;
  drawCard();
  (byId((id ? 'edit' : 'add') + (grouping ? '-group' : '')) ?? byId('search'))?.focus();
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
      ? await edit('change', { id: draft.id, fields: names.map((name) => ({ name, value: value(name), protected: draft.guarded.has(name) })) })
      : await edit('add', {
        group: takingGroup(draft.group),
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

/** The form of a group takes the place of the card, as that of an entry. */
function editGroup(group) {
  const name = group?.name ?? '';
  view.selected = null;
  view.entry = null;
  view.editor = {
    grouping: true, id: group?.id ?? null, parent: group ? null : takingGroup(view.group),
    values: { name }, before: { name }, open: new Set(),
  };
  drawCard();
  drawList();
  byId('group-name').focus();
}

function groupEditor(draft) {
  const { id, parent, values } = draft;
  return [h('form', { id: 'editor', onsubmit: saveGroup },
    h('h2', {}, t(id ? 'group_rename' : 'group_add')),
    h('p', { class: 'muted' }, t(id ? 'group_now' : 'group_place', { group: groupPath(id ?? parent) })),
    (draft.notes ?? []).map((note) => h('p', { class: 'note' }, note)),
    // Another program may have put several lines here: do not join them.
    field('group-name', t('group_name'), {
      value: values.name, oninput: (event) => { values.name = event.target.value; },
    }, /[\r\n]/.test(values.name) ? 'textarea' : 'input'),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', id: 'save', tabindex: 0 }, t('save')),
      button(t('cancel'), stopEditing, { id: 'cancel' })))];
}

function saveGroup(event) {
  event.preventDefault();
  const { id, parent, values: { name } } = view.editor;
  if (!name.trim() || (id && !changed().length)) {
    say(t(name.trim() ? 'no_changes' : 'group_unnamed'));
    byId('group-name').focus();
    return;
  }
  long('saving', async () => {
    state = id ? await edit('rename_group', { group: id, name }) : await edit('add_group', { parent, name });
    view.editor = null;
    view.group = id ?? state.created;
    drawCard();
    await loadList();
    drawGroups();
    say(t(id ? 'group_renamed' : 'group_added'));
    focus(byId('groups').querySelector('[aria-current]'));
  });
}

/** Another version is the database now, and it may not have this group. */
function rebaseGroup(draft) {
  const { id, parent } = draft;
  if (id && groupById(id)) draft.before.name = groupById(id).name;
  else if (id || takingGroup(parent) !== parent) {
    Object.assign(draft, { id: null, parent: state.root, before: { name: '' }, notes: [t('group_gone')] });
  }
}

// ---------------------------------------------------------------- versions

/** Ask what there is to choose from. If nothing is left, the database is open. */
async function loadVersions() {
  return showVersions(await call('versions'));
}

function showVersions(answer, message = 'choice_none_left') {
  if (answer.session) return settled(answer, message);
  view.versions = answer;
  startChoice(answer.choice);
  render();
}

/** A choice is carried out: the database is open, or the next version waits.
 *  Without an answer of the program the versions are compared anew. */
async function settled(next, message) {
  if (!next) {
    Object.assign(view, { versions: { rows: [], problems: [], copies: [] }, choosing: null });
    return loadVersions();
  }
  state = next;
  if (state.session === 'open') await rebase();
  await enter();
  if (!drawn) throw new Late();
  if (state.session === 'blocked') view.next = true;
  if (state.session === 'locked') say(t('locked_now'));
  else if (message) say(t(message));
}

/** The date of a version, if this program knows it. */
function saved(version) {
  return version.saved
    ? new Date(version.saved * 1000).toLocaleString(document.documentElement.lang)
    : t('date_unknown');
}

function versionsScreen() {
  const { rows, choice } = view.versions ?? { rows: [] };
  const onDisk = rows.find((version) => version.on_disk);
  // Without a usable file this is no choice between two: bring one back.
  const broken = rows.length > 0 && !onDisk?.opens;
  const what = !broken ? 'versions' : !onDisk ? 'missing' : onDisk.damaged ? 'damaged' : 'closed';
  const asks = view.versions?.asks;
  return [
    h('header', {},
      h('h1', {}, t(`${what}_title`, { name: state.file.name })), button(t('lock'), lock, { id: 'lock' })),
    broken ? h('p', { class: 'muted path' }, t('folder', { folder: state.file.folder })) : null,
    view.next ? h('p', { class: 'note', id: 'next-version' }, t('choice_next')) : null,
    view.editor ? h('p', { class: 'note' }, t('versions_draft')) : null,
    state.importing ? h('p', { class: 'note' }, t('versions_import')) : null,
    ...(!view.versions ? [] : choice ? choiceScreen() : [
      // Without a need to choose, the question of the phrase stands alone.
      rows.length && !asks?.waits ? h('p', { id: 'versions-about' }, t(asks?.kind === 'file' ? 'other_about' : `${what}_about`)) : null,
      asks ? askPhrase(asks) : null,
      asks && !asks.waits && rows.length ? h('p', {}, t('other_phrase_without')) : null,
      asks?.waits ? null : h('ul', {}, versionRows(rows, broken))]),
    // Nobody should move the file of a copy before that question has its answer.
    view.versions?.copies.length && !asks ? copiesNote() : null,
    // A comparison that has failed can be repeated.
    view.versions && !choice && !rows.length && !view.versions.copies.length
      ? h('div', { class: 'actions' }, button(t('compare_again'), () => compare(), { id: 'compare-again' })) : null,
  ].filter(Boolean);
}

/** A version is under another phrase. That is no damage: with its phrase it is
 *  compared like any other. */
function askPhrase({ kind, name, waits }) {
  const later = () => long('comparing', async () => showVersions(await call('phrase_later'), 'other_phrase_put_off'));
  const submit = (event) => {
    event.preventDefault();
    const phrase = byId('phrase').value;
    long('comparing', async () => {
      let answer;
      try {
        answer = await call('other_phrase', { phrase });
      } finally {
        for (const input of screen.querySelectorAll('input')) input.value = '';
      }
      await showVersions(answer);
    });
  };
  return h('form', { id: 'other-phrase', class: 'question', onsubmit: submit },
    h('p', {}, t(`other_phrase_${kind}`, { name })),
    waits ? h('p', {}, t('other_phrase_waits')) : null,
    field('phrase', t('phrase_other'), { type: 'password', required: true, 'data-first': true }),
    h('div', { class: 'actions' }, h('button', { type: 'submit', class: 'primary', tabindex: 0 }, t('compare_phrase')),
      waits ? button(t('other_phrase_later'), later, { id: 'phrase-later' }) : null));
}

/** Versions that cannot be compared with each other: only one of them opens. */
function versionRows(versions, broken) {
  const choose = t(broken ? 'version_restore' : 'version_choose');
  return versions.filter((version) => !broken || version.opens).map((version) => {
    const name = version.on_disk && version.accepted ? 'version_both'
      : version.accepted ? 'version_accepted'
        : version.on_disk ? 'version_disk' : broken ? 'version_kept' : 'version_other';
    return h('li', { class: 'version' },
      h('h2', {}, t(name)),
      version.accepted || version.saved ? h('p', { class: 'muted' }, t('version_date', { date: saved(version) })) : null,
      version.accepted || version.added === undefined ? null : h('p', {}, t('version_differs', version)),
      version.opens
        ? button(choose, () => long('saving', async () => {
          let next;
          try {
            next = await call('decide', { version: version.id });
          } catch (error) {
            if (error instanceof Refused) await loadVersions().catch(() => {});
            throw error;
          }
          await settled(next, broken ? 'version_restored' : 'version_done');
        }), { class: broken ? 'primary' : null, 'data-version': name, 'aria-label': `${choose}: ${t(name)}` })
        : h('p', { class: 'muted' }, t('version_closed')));
  });
}

// ---------------------------------------------------------------- history

async function openHistory() {
  const rows = await call('history');
  view.history = { rows, chosen: null, found: null, asking: false };
  render();
  say('');
}

function closeHistory() {
  view.history = null;
  render();
  act(loadList);
}

/** Every kept version. A choice first says what would change. */
function historyScreen() {
  const { rows, chosen, found, asking } = view.history;
  const redraw = (focus) => {
    render();
    byId(focus)?.focus();
  };
  const look = (id) => long('comparing', async () => {
    view.history.chosen = null;
    const answer = await call('compare', { version: id });
    Object.assign(view.history, { chosen: id, found: answer, asking: false });
    redraw('found');
  });
  const restore = () => long('saving', async () => {
    state = await change('restore', { version: chosen }, 'restored_locked');
    await enter();
    if (!drawn) throw new Late();
    say(t(state.session === 'locked' ? confirmed : 'restored'));
  });
  const ask = (value, focus) => () => {
    view.history.asking = value;
    redraw(focus);
  };
  const details = () => {
    const count = (found.added ?? 0) + (found.removed ?? 0) + (found.changed ?? 0);
    return h('div', { class: 'found', id: 'found', tabindex: -1 },
      h('p', {}, !found.opens ? t(found.damaged ? 'history_damaged' : found.phrase ? 'history_phrase' : 'version_closed')
        : count ? t('history_differs', { count, ...found }) : t('history_same')),
      found.groups ? h('p', {}, t('history_groups')) : null,
      !found.opens ? null : asking
        ? h('div', { class: 'actions' },
          h('p', { role: 'alert' }, t('restore_ask')),
          answerButton(t('restore_yes'), restore, { id: 'restore-yes' }),
          button(t('cancel'), ask(false, 'restore')))
        : button(t('restore'), ask(true, 'restore-yes'), { id: 'restore' }));
  };
  return [
    h('header', {},
      h('h1', {}, t('history_title', { name: state.file.name })),
      button(t('back'), closeHistory, { id: 'back', 'data-first': true }),
      button(t('lock'), lock, { id: 'lock' })),
    h('p', {}, t('history_about')),
    h('ul', {}, rows.map((version) => h('li', { class: 'version' },
      version.current
        ? h('p', {}, h('strong', {}, saved(version)), ` ${t('history_current')}`)
        : button(saved(version), () => look(version.id), {
          class: 'date', 'data-kept': version.id, 'aria-expanded': chosen === version.id ? 'true' : 'false',
        }),
      chosen === version.id ? details() : null))),
    rows.length < 2 ? h('p', { class: 'muted' }, t('history_none')) : null,
  ].filter(Boolean);
}

// ---------------------------------------------------------------- locking

/** The browser can hold an element until it paints again, which can take long in a
 *  window that nobody sees. So what is left of the screen holds nothing: no text,
 *  no other element and no action, which knows what it is about. */
function dismantle() {
  actions.abort();
  actions = new AbortController();
  strip(screen);
}

function strip(root) {
  for (const element of root.querySelectorAll('*')) {
    if (element.matches('input, textarea')) element.value = '';
    element.replaceChildren();
    // A label for a screen reader can name an entry.
    for (const name of element.getAttributeNames()) element.removeAttribute(name);
  }
  root.replaceChildren();
}

/** Forget everything from the database before anything else happens. */
function forget() {
  shownSession += 1;
  view = fresh();
  drawn = null;
  for (const pause of pauses) clearTimeout(pause);
  pauses.clear();
  dismantle();
  dropAgents();
  clearFailure();
  // It can name a group or a field. That something works stays there: its end
  // says what became of it.
  if (!byId('status').dataset.lasting) say('');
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

/** The program has locked by itself, or something else has changed. `held`: who
 *  asks holds the page, and lets it go only after the answer. True if the screen
 *  shows the session as it is. */
async function poll(held = false) {
  if (working && !held) return false;
  const next = await call('state').catch(() => null);
  if (!next || (working && !held) || next.session === 'working') return false;
  if (state.clipboard && !next.clipboard) say(t('cleared'));
  state.clipboard = next.clipboard;
  state.locks = next.locks;
  if (next.session === state.session) return true;
  if (next.session === 'locked') {
    forget();
    state = next;
    render();
    say(t('locked_now'));
  } else {
    state = next;
    enter();
  }
  return true;
}

/** Nobody knows whether the database is still open. A form would take a text that
 *  is dropped with the next answer, so there is none until then. */
function adrift() {
  forget();
  state = { session: 'adrift', locks: state.locks, language: state.language };
  render();
}

function adriftScreen() {
  return [
    h('header', {}, h('h1', {}, t('adrift_title'))),
    h('p', {}, t('adrift_about')),
    h('div', { class: 'actions' },
      button(t('adrift_again'), async () => { if (!await poll()) say(t('adrift_still')); }, { id: 'adrift-again', class: 'primary', 'data-first': true })),
  ];
}

/** After a change that leaves the screen as it is. False if the database was locked
 *  meanwhile: then that is said. */
async function goesOn(next) {
  state = next;
  if (state.session === 'open') return true;
  await enter();
  say(t(confirmed ?? 'locked_now'));
  return false;
}

/** The computer goes to sleep, the screen is locked, another user takes over or
 *  the idle minutes are over. Drop everything before asking anything: the page may
 *  not run again until the computer wakes up. No answer to a question from before
 *  is shown. An action that still works says at its end what became of it. */
window.pepperVaultSecured = () => {
  if (drawn === 'open' || drawn === 'blocked') forget();
  else shownSession += 1;
  for (const input of screen.querySelectorAll('input')) input.value = '';
  poll();
};

async function pollAlways() {
  await poll();
  setTimeout(pollAlways, 1000);
}

let touched = 0;

/** The owner is here. The program counts the idle minutes. */
function touch() {
  if (working || !['open', 'blocked'].includes(state.session) || Date.now() - touched < 5000) return;
  touched = Date.now();
  call('touch').catch(() => {});
}

for (const event of ['keydown', 'pointerdown', 'wheel']) {
  window.addEventListener(event, touch, { passive: true, capture: true });
}
// A key that is held down presses a button once: the next one can be the answer
// to the question that the first press has asked.
window.addEventListener('keydown', (event) => {
  if (event.repeat && event.key === 'Enter' && event.target.closest?.('button')) event.preventDefault();
}, true);
window.addEventListener('blur', concealAll);
document.addEventListener('visibilitychange', () => { if (!document.hidden) poll(); });

window.addEventListener('keydown', (event) => {
  if (working) return;
  const command = (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey;
  const locks = command && event.code === 'KeyL';
  if (event.key === 'Escape' ? escapeAgents() : !locks && screen.hidden) return;
  if (!['open', 'blocked'].includes(state.session)) return;
  // By the place of the key, so that it works in the Russian layout too.
  if (locks) {
    event.preventDefault();
    lock();
  } else if (state.session === 'blocked') {
    // Escape would drop the answers.
  } else if (view.importing) {
    // Escape would drop every answer: only the button cancels an import.
  } else if (view.history) {
    if (event.key === 'Escape') closeHistory();
  } else if (view.safety) {
    if (event.key === 'Escape') closeSafety();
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
  } else if (event.key === 'Escape') byId('ask-cancel')?.click();
});

/** The session as the program says it is now. */
function become(next) {
  state = next;
}

export {
  act, adrift, answerButton, become, button, byId, call, change, changed, clearFailure, compare, conceal, drawGroups, field, fieldName, focus, forget,
  goesOn, h, hold, isSetting, settingName, loadList, lock, long, poll, render, saved, say, screen, settled, showFailure, state, strip, view, warn, FIELDS, PLAIN, Refused,
};

async function start() {
  const first = await call('state').catch(() => null);
  if (first && first.session !== 'working') state = first;
  const language = state.language ?? (navigator.language.startsWith('ru') ? 'ru' : 'en');
  speak(language);
  if (!state.language) await call('language', { language }).catch(() => {});
  enter();
  pollAlways();
  startUpdates();
  startAgents();
}

start();
