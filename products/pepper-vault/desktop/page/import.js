// The import of a TXT or dotenv file. The program reads the file, finds the
// places that are alike and offers a reading. Nothing counts before the owner
// has confirmed it, and before that each place says what becomes of it. A title,
// a login and an address are in the open, as on a card. Show opens the rest.
import { t } from './texts.js';
import {
  act, answerButton, become, button, byId, call, change, conceal, drawGroups, fieldName, focus, h, loadList, lock, long,
  render, say, screen, state, view, PLAIN, Refused,
} from './app.js';

/** So many entries are drawn at first. */
const ROWS = 100;
const ENVIRONMENTS = ['prod', 'preprod', 'stage', 'test', 'qa', 'uat', 'sandbox', 'dev', 'local'];
const FIELD_PARTS = ['title', 'login', 'password', 'url', 'note', 'skip'];
/** What one of two values in a line can be. */
const HALF_PARTS = ['login', 'password', 'url', 'skip'];
/** Before the answer to these, each place says what becomes of it. */
const FORESEEN = ['lines', 'labels', 'value', 'repeated'];
/** Questions about what lines are. */
const READING = ['lines', 'labels'];

/** `open` holds the places that are shown now. It is emptied with the rest.
 *  `seen` is the answer whose outcome is on the screen: only that one counts. */
function show(look, more = {}) {
  view.importing = { look, open: new Set(), seen: null, rows: ROWS, editing: null, form: !look.table, done: null, ...more };
  render();
  foresee();
}

export function startImport() {
  return long('import_picking', async () => {
    const look = await call('import_pick');
    if (!look) return;
    show(look);
    focus(byId('kind'));
  });
}

/** The database was opened again with an import that waits. */
export async function openImport() {
  show(await call('import_look'));
  focusNext();
}

export function importScreen() {
  const { look, done, form } = view.importing;
  const body = done ? doneScreen(done) : form ? readForm(look) : tableScreen(look);
  return [
    h('header', {},
      h('h1', { id: 'import-title', tabindex: -1 }, t('import_title', { file: look.file })),
      done ? null : button(t('import_cancel'), cancel, { id: 'import-cancel' }),
      button(t('lock'), lock, { id: 'lock' })),
    ...body,
  ];
}

function cancel() {
  return act(async () => {
    become(await call('import_cancel'));
    view.importing = null;
    render();
    say(t('import_cancelled'));
    await loadList();
    focus(byId('import'));
  });
}

// ---------------------------------------------------------------- the file

function choice(id, label, options, chosen, attributes = {}) {
  return h('div', { class: 'field' },
    h('label', { for: id }, label),
    h('select', { id, ...attributes }, options.map(([value, text]) => h('option', { value, selected: value === chosen }, text))));
}

function readForm(look) {
  const submit = (event) => {
    event.preventDefault();
    act(async () => {
      show(await call('import_read', { kind: byId('kind').value, letters: byId('letters').value }));
      focusNext();
    });
  };
  return [
    h('p', {}, t('import_about')),
    look.table?.step ? h('p', { class: 'note' }, t('import_resets')) : null,
    h('form', { onsubmit: submit, id: 'import-form' },
      choice('kind', t('import_kind'), [['txt', t('kind_txt')], ['dotenv', t('kind_dotenv')]], look.kind, { 'data-first': true }),
      choice('letters', t('import_letters'),
        ['utf8', 'windows1251', 'utf16le', 'utf16be'].map((one) => [one, t(`letters_${one}`)]), look.letters),
      h('div', { class: 'actions' }, h('button', { type: 'submit', class: 'primary', tabindex: 0, id: 'import-read' }, t('import_read')),
        look.table ? button(t('back'), () => { show(look); focusNext(); }, { id: 'import-back' }) : null)),
  ].filter(Boolean);
}

/** The next question, or what is to be saved. */
function focusNext() {
  focus(byId('question-title') ?? byId('import-ready') ?? byId('import-title'));
}

// ---------------------------------------------------------------- the table

/** `3, 5–8`: the numbers of lines, short. */
function ranges(lines) {
  const parts = [];
  for (const line of lines) {
    const last = parts.at(-1);
    if (last && last[1] + 1 === line) last[1] = line;
    else parts.push([line, line]);
  }
  return parts.map(([from, to]) => (from === to ? `${from}` : `${from}–${to}`)).join(', ');
}

function numbered(lines) {
  return t(lines.length === 1 ? 'import_line' : 'import_lines', { lines: ranges(lines) });
}

const environmentName = (code) => t(code ? `environment_${code}` : 'environment_none');

/** A correction that is typed but not applied would be lost without a word. */
function unfinished() {
  if (view.importing.editing === null) return false;
  say(t('import_unfinished'));
  focus(byId('draft-title'));
  return true;
}

/** One request that gives the table anew. */
function next(op, values, then = focusNext) {
  return act(async () => {
    const { rows } = view.importing;
    show(await call(op, values), { rows });
    then();
  });
}

function tableScreen(look) {
  const { table } = look;
  const { counts, question } = table;
  const ready = !question && table.drafts.length > 0;
  return [
    h('p', {}, t('import_target', { base: state.file.name, group: look.group })),
    h('p', { id: 'import-counts' }, t('import_counts', counts)),
    counts.partial.length ? h('p', { class: 'muted', id: 'import-partial' }, t('import_partial', { lines: ranges(counts.partial) })) : null,
    question ? questionPanel(table) : null,
    ready ? h('section', { class: 'question' },
      h('h2', { id: 'import-ready', tabindex: -1 }, t('import_ready')),
      h('p', {}, t('import_check')),
      h('div', { class: 'actions' }, answerButton(t('import_save', { count: table.drafts.length }), save, { id: 'import-yes' }))) : null,
    !question && !ready ? h('p', { id: 'import-nothing' }, t('import_nothing')) : null,
    h('div', { class: 'actions' },
      table.step ? button(t('import_undo'), () => unfinished() || next('import_undo', {}), { id: 'import-undo' }) : null,
      button(t('import_again'), () => unfinished() || show(look, { form: true }), { id: 'import-again' })),
    draftList(table),
    leftOut('import_open', table.open),
    leftOut('import_comments', table.comments),
    leftOut('import_skipped', table.skipped),
  ].filter(Boolean);
}

/** A hidden value with its Show button. Leaving the window hides it, as it does
 *  on a card. */
export function hidden(label, read, name) {
  const shown = h('span', { class: 'secret', 'data-value': label, 'aria-label': t('hidden') }, '••••••••');
  const toggle = button(t('show'), () => act(async () => {
    if (shown.dataset.open) return conceal(shown, toggle);
    const text = await read();
    if (!shown.isConnected) return;
    shown.textContent = text || t('empty');
    shown.dataset.open = 'yes';
    shown.removeAttribute('aria-label');
    toggle.textContent = t('hide');
    toggle.setAttribute('aria-label', t('of_field', { action: t('hide'), field: label }));
  }), { 'data-show': name, 'aria-label': t('of_field', { action: t('show'), field: label }) });
  return [shown, toggle];
}

function row(label, lines, name, read) {
  const [shown, toggle] = hidden(`${label}, ${numbered(lines)}`, read, name);
  return h('div', { class: 'row', 'data-line': lines[0] },
    h('dt', {}, label, h('span', { class: 'where' }, numbered(lines))), h('dd', {}, shown), h('div', { class: 'tools' }, toggle));
}

const raw = (lines) => async () => (await call('import_reveal', { lines, name: null })).join('\n');

function draftList(table) {
  const { rows, editing } = view.importing;
  // The rest of the screen stays: a half-given answer above is not lost.
  const redrawn = () => byId('drafts').replaceWith(draftList(table));
  const drafts = table.drafts.slice(0, rows).map((draft) => {
    const title = draft.title || t('untitled');
    return h('section', { class: 'draft', 'data-draft': draft.id },
      h('div', { class: 'actions' },
        h('h3', {}, title),
        h('span', { class: 'environment' }, draft.environments.map(environmentName).join(', ')),
        editing === draft.id ? null : button(t('import_correct'), () => {
          if (unfinished()) return;
          view.importing.editing = draft.id;
          redrawn();
          focus(byId('draft-title'));
        }, { class: 'quiet', 'data-correct': draft.id, 'aria-label': `${t('import_correct')}: ${title}` })),
      editing === draft.id ? correction(table, draft, redrawn) : null,
      h('dl', {},
        draft.fields.filter(({ name }) => name !== 'Title').map(({ name, lines }) => row(fieldName(name), lines, name,
          async () => (await call('import_reveal', { lines: [lines[0]], name }))[0])),
        draft.notes.length ? row(t('Notes'), draft.notes, 'Notes', raw(draft.notes)) : null));
  });
  const left = table.drafts.length - drafts.length;
  if (!drafts.length) return null;
  return h('section', { id: 'drafts', 'aria-labelledby': 'drafts-title' },
    h('h2', { id: 'drafts-title' }, t('import_drafts', { count: table.drafts.length })),
    drafts,
    left > 0 ? button(t('import_more', { count: left }), () => {
      view.importing.rows += ROWS;
      redrawn();
      focus(screen.querySelector(`[data-correct="${table.drafts[rows].id}"]`));
    }, { id: 'import-more' }) : null);
}

/** What is in no entry stands apart, so that no line gets lost unseen. */
function leftOut(key, lines) {
  if (!lines.length) return null;
  return h('dl', { id: key.replace('_', '-') }, row(t(key), lines, key, raw(lines)));
}

/** The title, the environment and the fields of one entry, before the save. */
function correction(table, draft, redrawn) {
  const mixed = draft.environments.length > 1;
  const now = draft.environments[0] ?? '';
  const standard = { Title: 'title', UserName: 'login', Password: 'password', URL: 'url' };
  const leave = () => {
    view.importing.editing = null;
    redrawn();
    focus(screen.querySelector(`[data-correct="${draft.id}"]`));
  };
  const submit = (event) => {
    event.preventDefault();
    const title = byId('draft-title').value;
    const environment = byId('draft-environment').value;
    const parts = [...screen.querySelectorAll('[data-part]')].filter((one) => one.value !== one.dataset.part)
      .map((one) => [Number(one.dataset.of), one.dataset.name, one.value]);
    const values = { step: table.step, draft: draft.id, parts };
    if (title.trim() && title !== (draft.entered ?? '')) values.title = title;
    if (environment !== (mixed ? '*' : now)) values.environment = environment;
    if (!parts.length && values.title === undefined && values.environment === undefined) {
      say(t('no_changes'));
      return;
    }
    next('import_correct', values, () => focus(screen.querySelector(`[data-correct="${draft.id}"]`) ?? byId('import-title')));
  };
  return h('form', { id: 'correction', onsubmit: submit },
    h('div', { class: 'field' }, h('label', { for: 'draft-title' }, t('part_title')),
      h('input', { id: 'draft-title', ...PLAIN, value: draft.entered ?? '' })),
    choice('draft-environment', t('environment'), [
      ...(mixed ? [['*', draft.environments.map(environmentName).join(', ')]] : []),
      ['', t('environment_none')], ...ENVIRONMENTS.map((code) => [code, environmentName(code)])], mixed ? '*' : now),
    draft.fields.map(({ name, lines, two }, at) => {
      const part = standard[name] ?? 'own';
      const options = [...(part === 'own' ? [['own', fieldName(name)]] : []),
        ...(two ? HALF_PARTS : FIELD_PARTS).map((one) => [one, t(`part_${one}`)])];
      return choice(`field-${at}`, `${fieldName(name)}, ${numbered(lines)}`, options, part,
        { 'data-part': part, 'data-of': lines[0], 'data-name': name });
    }),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', tabindex: 0, id: 'correct-yes' }, t('import_apply')),
      button(t('cancel'), leave)));
}

// ---------------------------------------------------------------- questions

function questionPanel(table) {
  const { question } = table;
  const { ask, items } = question;
  const several = items.length > 1;
  const about = {
    lines: () => t(question.places.length > 1 ? 'ask_block' : 'ask_line'),
    labels: () => t('ask_labels'),
    value: () => t(`ask_${question.doubt}`),
    environments: () => t('ask_environments'),
    repeated: () => t('ask_repeated'),
    untitled: () => t('ask_untitled'),
    same: () => t('ask_same'),
  }[ask]();
  const apply = () => {
    if (unfinished()) return;
    const values = given(table);
    if (!values.items.length) {
      say(t('import_none_chosen'));
      return;
    }
    // Only what the owner sees on the screen is applied.
    if (FORESEEN.includes(ask) && view.importing.seen !== JSON.stringify(values)) {
      say(byId('import-sight').firstChild?.textContent ?? '');
      return;
    }
    if (ask === 'untitled') values.titles = values.items.map((item) => screen.querySelector(`[data-title="${item}"]`).value);
    next('import_reply', values);
  };
  const places = READING.includes(ask) ? placeForm(question) : [choiceForm(question)];
  return h('section', { class: 'question', 'aria-labelledby': 'question-title' },
    h('p', { class: 'muted', id: 'import-left' }, t('import_left', { count: table.questions, open: table.counts.open })),
    h('h2', { id: 'question-title', tabindex: -1 }, about),
    FORESEEN.includes(ask) ? h('p', { class: 'muted' }, t('ask_offer')) : null,
    ask === 'environments' ? h('ul', {}, question.environments.map(({ environment, lines: own }) =>
      h('li', {}, `${environmentName(environment)}: ${numbered(own)}`))) : null,
    places,
    ask === 'environments' ? null : h('dl', { class: 'places' }, items.map((item, at) => itemRow(question, item, at, several))),
    ask === 'environments' ? null : h('p', { id: 'import-scope', role: 'status' }, scope(items, items.map((_, at) => at))),
    h('div', { id: 'import-sight' }),
    h('div', { class: 'actions' }, answerButton(t(several ? 'import_apply_all' : 'import_apply'), apply, { id: 'apply-yes' })));
}

function choiceForm({ ask, doubt, choices }) {
  // These two mean something else in each question.
  const more = { read: `_${doubt}`, keep: `_${ask}` };
  const text = (one) => t(['note', 'skip'].includes(one) ? `part_${one}` : `choice_${one}${more[one] ?? ''}`);
  return choice('choice', t('import_answer'), choices.map((one) => [one, text(one)]), choices[0], { onchange: foresee });
}

/** For how many places and lines the answer is, before it is given. */
function scope(items, at) {
  const lines = at.reduce((sum, item) => sum + items[item].lines.length, 0);
  return t(items.length > 1 ? 'import_scope' : 'import_scope_one', { places: at.length, lines });
}

/** The answer as it stands on the screen. */
function given({ step, question }) {
  const ticks = [...screen.querySelectorAll('[data-item]')];
  const items = question.items.length > 1 ? ticks.filter((one) => one.checked).map((one) => Number(one.dataset.item)) : [0];
  return READING.includes(question.ask)
    ? { step, items, readings: readings(question) }
    : { step, items, choice: byId('choice').value };
}

/** A select for each line of the place, and more for the parts of a line. */
function placeForm({ places }) {
  const parts = (at, count, proposed, named) => Array.from({ length: count }, (_, part) => choice(`part-${at}-${part}`,
    t('import_part', { number: part + 1 }), ['title', ...(named ? ['own'] : []), ...HALF_PARTS].map((one) => [one, t(`part_${one}`)]),
    proposed?.[part] ?? ['title', 'login', 'password'].at(part - count), { onchange: foresee }));
  const single = places.length === 1;
  return places.map(({ options, proposed, wide, named }, at) => {
    const cut = Array.isArray(proposed);
    const now = cut ? { 2: 'two', 3: 'three' }[proposed.length] : proposed;
    const box = h('div', { class: 'parts' });
    const fill = (value) => {
      const count = { two: 2, three: 3 }[value];
      box.replaceChildren(...(count ? parts(at, count, cut && proposed.length === count ? proposed : null, named) : []));
    };
    fill(now);
    const label = single ? t(wide ? 'import_these' : 'import_this') : t('import_place', { number: at + 1 });
    return h('div', { class: 'place' },
      choice(`place-${at}`, label, options.map((one) => [one, t(`part_${one}`)]), now, {
        onchange: (event) => {
          fill(event.target.value);
          foresee();
        },
      }), box);
  });
}

function readings({ places }) {
  return places.map((_, at) => {
    const value = byId(`place-${at}`).value;
    const count = { two: 2, three: 3 }[value];
    return count ? Array.from({ length: count }, (_none, part) => byId(`part-${at}-${part}`).value) : value;
  });
}

let looks = 0;

/** Whether the outcome of the present answer is on the screen, and if not, why.
 *  Without it the answer cannot be applied. The button keeps the focus. */
function sight(why, ...more) {
  const box = byId('import-sight');
  const apply = byId('apply-yes');
  if (box.contains(document.activeElement)) apply.focus();
  // It was said to who pressed too early, and holds no more.
  if (box.firstChild && byId('status').textContent === box.firstChild.textContent) say('');
  box.replaceChildren(...(why ? [h('p', { class: 'muted' }, t(why)), ...more] : []));
  if (why) apply.setAttribute('aria-disabled', 'true');
  else apply.removeAttribute('aria-disabled');
  screen.querySelector('.places').setAttribute('aria-busy', String(why === 'import_wait'));
}

/** What the answer on the screen would do. The program tries it out and tells
 *  each place its title and its parts. Nothing is decided by that. */
async function foresee() {
  const own = ++looks;
  const { look, open, form, done } = view.importing;
  const question = look.table?.question;
  if (form || done || !question || question.ask === 'environments') return;
  const values = given(look.table);
  byId('import-scope').textContent = scope(question.items, values.items);
  if (!FORESEEN.includes(question.ask)) return;
  view.importing.seen = null;
  sight('import_wait');
  let places = {};
  let refused = false;
  try {
    if (values.items.length) places = await call('import_preview', { ...values, shown: [...open].filter((at) => values.items.includes(at)) });
  } catch (error) {
    if (!(error instanceof Refused)) return;
    if (error.failure.code !== 'import_answer') {
      if (own === looks && view.importing?.look === look) sight('import_unseen', button(t('import_retry'), foresee, { id: 'import-retry' }));
      return act(() => { throw error; });
    }
    refused = true;
  }
  // Another choice was made meanwhile, or another table is on the screen.
  if (own !== looks || view.importing?.look !== look || !byId('import-sight')) return;
  question.items.forEach((item, at) => {
    const place = places[at];
    const title = screen.querySelector(`[data-name-of="${at}"]`);
    if (!title) return;
    title.textContent = (place ? place.title : item.title) || t('untitled');
    const missing = t(refused && values.items.includes(at) ? 'import_impossible' : 'import_later');
    screen.querySelector(`[data-place="${at}"]`).replaceChildren(...(place
      ? place.parts.length ? [...place.parts.map((part) => partLine(part, open.has(at), title.textContent)),
        place.left.length ? h('div', { class: 'muted' }, t('import_left_out', { signs: place.left.join(' ') })) : ''] : [h('div', { 'data-becomes': 'Title' }, `${t('part_title')}: `, h('span', { class: 'value' }, title.textContent))]
      : [h('div', { class: 'muted' }, missing)]));
    const toggle = screen.querySelector(`[data-show="item-${at}"]`);
    toggle.hidden = !place?.parts.some(({ name }) => !SHOWN[name]);
    toggle.textContent = t(open.has(at) ? 'hide' : 'show');
    toggle.setAttribute('aria-label', t('of_field', { action: toggle.textContent, field: title.textContent }));
  });
  sight(refused ? 'import_impossible' : null);
  if (!refused) view.importing.seen = JSON.stringify(values);
}

/** The fields that an entry shows without being asked. */
const SHOWN = { UserName: 'part_login', URL: 'part_url' };

function partLine({ name, text }, open, title) {
  const label = name === null ? t('part_skip') : SHOWN[name] ? t(SHOWN[name]) : fieldName(name);
  // The window can have been left since the program was asked.
  const value = SHOWN[name] ? h('span', { class: 'value' }, text || t('empty'))
    : open && text !== null ? h('span', { class: 'secret', 'data-value': title, 'data-open': 'yes' }, text || t('empty'))
      : h('span', { class: 'secret', 'data-value': title, 'aria-label': t('hidden') }, '••••••••');
  return h('div', { 'data-becomes': name ?? 'skip' }, `${label}: `, value);
}

/** A place has the name of its entry. The numbers of its lines come after it. */
function itemRow(question, item, at, several) {
  const title = item.title || t('untitled');
  const where = [item.name ? fieldName(item.name) : null, numbered(item.lines)].filter(Boolean).join(', ');
  const label = [h('span', { class: 'name', 'data-name-of': at }, title), h('span', { class: 'where' }, where)];
  const foreseen = FORESEEN.includes(question.ask);
  const [shown, toggle] = foreseen ? [h('div', { 'data-place': at }), button(t('show'), () => {
    const { open } = view.importing;
    if (!open.delete(at)) open.add(at);
    foresee();
  }, { 'data-show': `item-${at}`, hidden: true })]
    : hidden(`${title}, ${where}`, async () => (await call('import_reveal', { lines: item.lines, name: null })).join('\n'), `item-${at}`);
  return h('div', { class: 'row', 'data-line': item.lines[0] },
    h('dt', {},
      several ? h('label', { class: 'check' }, h('input', { type: 'checkbox', 'data-item': at, checked: true, onchange: foresee }), h('span', {}, label)) : label,
      question.ask === 'untitled' ? h('input', { 'data-title': at, ...PLAIN, 'aria-label': `${t('part_title')}, ${where}`, placeholder: t('part_title') }) : null),
    h('dd', {}, shown), h('div', { class: 'tools' }, toggle));
}

// ---------------------------------------------------------------- the save

function save() {
  if (unfinished()) return null;
  return long('import_saving', async () => {
    let answer;
    try {
      answer = await change('import_save', {}, 'import_locked');
    } catch (error) {
      if (error.failure) error.failure.edit = true;
      // It is in the database, so there is nothing to save any more.
      const now = error.failure?.saved === 'yes' ? await call('state').catch(() => null) : null;
      if (now?.session === 'open' && !now.importing) {
        become(now);
        await leave(null);
      }
      throw error;
    }
    become(answer);
    show(view.importing.look, { done: answer });
    say(t('import_saved'));
    focus(byId('import-done'));
  });
}

/** To the entries of this group. What was open or sought before the import is
 *  not in it. */
function leave(group) {
  Object.assign(view, { importing: null, group, query: '', selected: null, entry: null });
  render();
  drawGroups();
  return loadList();
}

/** What became of every line, and what is left for the owner to do. */
function doneScreen({ imported, created }) {
  const { look } = view.importing;
  return [
    h('h2', { id: 'import-done', tabindex: -1 }, t('import_done', { count: imported.entries, group: look.group })),
    h('p', { id: 'import-result' }, t('import_result', imported)),
    imported.partial.length ? h('p', {}, t('import_partial', { lines: ranges(imported.partial) })) : null,
    h('p', {}, t('import_checked')),
    h('p', { class: 'note' }, t('import_advice', { file: look.file })),
    h('div', { class: 'actions' }, button(t('import_close'), () => act(async () => {
      await leave(created);
      focus(byId('groups').querySelector('[aria-current]'));
    }), { class: 'primary', id: 'import-close' })),
  ].filter(Boolean);
}
