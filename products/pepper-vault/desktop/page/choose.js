// The choice between two versions of the database. The program compares them and
// says which of the two has changed what. Every value is hidden until Show. A new
// version is written only after a summary that the owner has confirmed.
import { t } from './texts.js';
import {
  answerButton, button, call, change, compare, fieldName, focus, h, long, render, saved, screen, settled, view,
  warn, Refused,
} from './app.js';
import { hidden } from './import.js';

/** `answers` has the side that is taken for each difference, or null. */
export function startChoice(choice) {
  view.choosing = choice && {
    choice,
    answers: (choice.items ?? []).map((item) => item.offer),
    foundation: choice.foundation ?? 0,
    fields: !choice.foreign && !choice.same && choice.only === null,
    plan: null,
    drops: new Set(),
    asking: null,
  };
}

const sideName = (side) => {
  const { kind, name } = view.choosing.choice.sides[side];
  return t(`side_${kind}`, { name });
};
const quoted = (title) => (title === null ? t('title_hidden') : title || t('untitled'));
const placeName = ({ path, bin }) => (bin ? t('bin') : path.join(' / ') || t('root'));

function redraw(selector) {
  render();
  focus(screen.querySelector(selector));
}

// ------------------------------------------------------------- differences

/** What the difference is about. */
function subject(item) {
  if (item.kind === 'field') return fieldName(item.name);
  if (item.kind === 'protection') return t('differs_protection', { field: fieldName(item.name) });
  return t(`differs_${item.kind}`);
}

function heading(item) {
  if (item.entry) return quoted(item.entry.title);
  const [one, two] = item.names;
  return t('group_named', { name: one ?? two });
}

/** What this side has in the place of the difference. */
function sideValue(item, side, at) {
  const label = `${subject(item)}, ${sideName(side)}`;
  const read = (name) => () => call('choice_reveal', { side, id: item.entry.id, field: name });
  if (item.kind === 'field') {
    return item.there[side] ? hidden(label, read(item.name), `${at}-${side}`) : [h('span', {}, t('differs_no_field'))];
  }
  if (item.kind === 'protection') return [h('span', {}, t(item.protected[side] ? 'protection_on' : 'protection_off'))];
  if (item.kind === 'place' || item.kind === 'group_place') return [h('span', {}, placeName(item.places[side]))];
  if (item.kind === 'group_name') return [h('span', {}, item.names[side])];
  return [h('span', {}, t(item.there[side] ? 'differs_there' : 'differs_gone'))];
}

/** Who has changed it, as far as the program knows. */
function origin(item) {
  if (item.clash) return t('origin_clash');
  if (!item.changed) return null;
  if (item.changed[0] && item.changed[1]) return t('origin_both');
  return t('origin_one', { version: sideName(item.changed[0] ? 0 : 1) });
}

function difference(item, at) {
  const { fields, answers, foundation } = view.choosing;
  const fixed = item.fixed[foundation];
  const sides = [0, 1].map((side) => {
    const [value, ...tools] = sideValue(item, side, at);
    const id = `take-${at}-${side}`;
    return h('div', { class: 'row' },
      h('dt', {}, fields
        ? h('label', { class: 'check', for: id },
          h('input', {
            type: 'radio', id, name: `take-${at}`, value: side, disabled: fixed,
            checked: fixed ? side === foundation : answers[at] === side,
            onchange: () => { answers[at] = side; },
          }), sideName(side))
        : sideName(side)),
      h('dd', {}, value),
      h('div', { class: 'tools' }, tools));
  });
  // Every value of an entry that only one side has can be looked at.
  const side = item.there?.[0] ? 0 : 1;
  const whole = item.kind !== 'entry' ? null : h('details', {},
    h('summary', { tabindex: 0 }, t('entry_whole')),
    item.fields.map((name) => {
      const [value, show] = hidden(fieldName(name), () => call('choice_reveal', { side, id: item.entry.id, field: name }), `${at}-${name}`);
      return h('div', { class: 'row' }, h('dt', {}, fieldName(name)), h('dd', {}, value), h('div', { class: 'tools' }, show));
    }),
    item.attachments.length ? h('p', {}, t('entry_attachments', { names: item.attachments.join(', ') })) : null);
  const says = [origin(item), fields && fixed ? t('origin_fixed', { version: sideName(foundation) }) : null];
  return h('fieldset', { class: 'difference', 'data-item': at, 'data-kind': item.kind },
    h('legend', {}, subject(item)),
    says.filter(Boolean).map((text) => h('p', { class: item.clash ? 'note' : 'muted' }, text)),
    h('dl', {}, sides), whole);
}

/** The differences of one entry or group stand together. */
function differences() {
  const { items } = view.choosing.choice;
  const about = new Map();
  items.forEach((item, at) => {
    const key = item.entry?.id ?? `group-${at}`;
    if (!about.has(key)) about.set(key, []);
    about.get(key).push([item, at]);
  });
  return [...about.values()].map((parts) => {
    const [[first]] = parts;
    const place = first.entry && first.kind !== 'place' ? h('p', { class: 'muted' }, placeName(first.entry)) : null;
    return h('section', { class: 'about' }, h('h2', {}, heading(first)), place, parts.map(([item, at]) => difference(item, at)));
  });
}

// ------------------------------------------------------------- what stays

const attachmentName = ({ entry, name }) => `${quoted(entry.title)}: ${name}`;

/** Parts that the program cannot bring from one version to the other. They stay as
 *  they are in the foundation, and the owner hears that before the answer. */
function staying() {
  const { choice, foundation, fields } = view.choosing;
  const { attachments, entries, groups, loses } = choice;
  const names = entries.map((entry) => quoted(entry.title)).concat(groups);
  const rows = attachments.map((one) => h('li', {}, attachmentName(one), ' ',
    one.there[0] && one.there[1] ? t('attachment_differs') : t('attachment_only', { version: sideName(one.there[0] ? 0 : 1) })));
  if (!fields) {
    return rows.length || names.length ? h('section', {}, h('h2', {}, t('stays_differs')), h('ul', {}, rows),
      names.length ? h('p', {}, t('stays_rest', { names: names.join(', ') })) : null) : null;
  }
  const from = [0, 1].map((side) => h('label', { class: 'check' },
    h('input', {
      type: 'radio', name: 'foundation', id: `foundation-${side}`, checked: side === foundation, disabled: choice.read_only[side],
      onchange: () => {
        view.choosing.foundation = side;
        redraw(`#foundation-${side}`);
      },
    }), sideName(side)));
  return h('fieldset', { class: 'difference', id: 'foundation' },
    h('legend', {}, t('stays_title')),
    h('p', {}, t('stays_about')),
    h('div', { class: 'actions' }, from),
    choice.read_only.some(Boolean) ? h('p', { class: 'muted' }, t('stays_read_only')) : null,
    rows.length ? h('ul', {}, rows) : null,
    names.length ? h('p', {}, t('stays_rest', { names: names.join(', ') })) : null,
    loses[foundation].length ? h('p', { class: 'note', id: 'loses' },
      t('stays_loses', { names: loses[foundation].map(attachmentName).join('; ') })) : null);
}

// ----------------------------------------------------------------- answers

/** What an answer that failed leaves on the screen. */
async function failed(error) {
  if (!(error instanceof Refused)) return;
  const { failure } = error;
  if (failure.holds !== undefined && failure.holds !== null) {
    // The same summary can be confirmed again.
    failure.file = t('choice_holds', { version: sideName(failure.holds) });
    return;
  }
  if (['conflict_copy', 'choice_attachment'].includes(failure.code)) return;
  // The new version can be the database already, with one of the last steps open.
  const next = await call('state').catch(() => null);
  if (next?.session === 'locked' || next?.session === 'working') return;
  await settled(next?.session === 'open' ? next : null).catch((problem) => {
    if (problem instanceof Refused) render();
  });
}

const answer = (op, values, message) => long('saving', async () => {
  let next;
  try {
    next = await change(op, values, 'choice_locked');
  } catch (error) {
    await failed(error);
    throw error;
  }
  await settled(next, message);
});

/** Take one version whole. If that loses an attachment of the other one, the
 *  owner has to say yes to it first. */
function takeWhole(side, drops = false) {
  const { choice } = view.choosing;
  if (!drops && choice.loses?.[side].length) {
    view.choosing.asking = side;
    redraw('#whole-yes');
    return;
  }
  answer('decide', { version: choice.sides[side].id, drops }, 'version_done');
}

function askWhole(side) {
  const { choice } = view.choosing;
  const back = () => {
    view.choosing.asking = null;
    redraw(`[data-whole="${side}"]`);
  };
  return h('section', { class: 'question', role: 'alertdialog', 'aria-labelledby': 'whole-ask' },
    h('p', { id: 'whole-ask' }, t('whole_ask', { version: sideName(side) })),
    h('ul', {}, choice.loses[side].map((one) => h('li', {}, attachmentName(one)))),
    h('div', { class: 'actions' },
      answerButton(t('whole_yes'), () => takeWhole(side, true), { id: 'whole-yes' }),
      button(t('cancel'), back, { id: 'whole-cancel' })));
}

function wholeButtons(sides) {
  return sides.map((side) => button(t('whole', { version: sideName(side) }), () => takeWhole(side), { 'data-whole': side }));
}

/** Try the answers in memory and show what comes of them. */
function sum() {
  const { answers, foundation, choice } = view.choosing;
  const open = choice.items.findIndex((item, at) => !item.fixed[foundation] && answers[at] === null);
  if (open >= 0) {
    const count = choice.items.filter((item, at) => !item.fixed[foundation] && answers[at] === null).length;
    warn(t('choice_left', { count }));
    focus(screen.querySelector(`#take-${open}-0`));
    return;
  }
  long('choice_trying', async () => {
    try {
      const plan = await call('choice_plan', { foundation, answers });
      Object.assign(view.choosing, { plan, drops: new Set() });
    } catch (error) {
      if (error instanceof Refused && error.failure.code === 'internal') await failed(error);
      throw error;
    }
    redraw('#sum');
  });
}

function summary() {
  const { choice, plan, drops } = view.choosing;
  const write = () => {
    if (drops.size < plan.lost.length) {
      warn(t('sum_drops_open'));
      focus(plan.lost.map((_, at) => screen.querySelector(`#drop-${at}`)).find((box) => !box.checked));
      return;
    }
    answer('choice_write', { plan: plan.plan, drops: [...drops] }, 'choice_saved');
  };
  const back = () => {
    view.choosing.plan = null;
    redraw('#choice-sum');
  };
  const rows = choice.items.map((item, at) => {
    const side = plan.taken[at];
    const there = item.there?.[side] !== false;
    const place = plan.places[at];
    return h('li', { 'data-taken': side },
      h('strong', {}, `${heading(item)}, ${subject(item)}: `), sideName(side),
      item.kind === 'entry' || item.kind === 'group' ? `. ${t(there ? 'differs_there' : 'differs_gone')}` : null,
      item.kind === 'field' && !there ? `. ${t('differs_no_field')}` : null,
      place ? `. ${t('sum_place', { group: placeName(place) })}` : null);
  });
  return [
    h('h2', { id: 'sum', tabindex: -1 }, t('sum_title')),
    h('p', {}, t('sum_about', { version: sideName(plan.foundation) })),
    rows.length ? h('ul', { class: 'sum' }, rows) : null,
    plan.copied ? h('p', { class: 'muted' }, t('sum_copied')) : null,
    plan.lost.length ? h('fieldset', { class: 'question', id: 'lost' },
      h('legend', {}, t('sum_lost')),
      h('p', {}, t('sum_lost_about')),
      plan.lost.map((one, at) => h('label', { class: 'check' },
        h('input', {
          type: 'checkbox', id: `drop-${at}`, checked: drops.has(at),
          onchange: (event) => { drops[event.target.checked ? 'add' : 'delete'](at); },
        }), t('sum_drop', { name: attachmentName(one), version: sideName(one.side) })))) : null,
    h('p', {}, t('sum_copies')),
    h('div', { class: 'actions' },
      answerButton(t('sum_write'), write, { id: 'choice-write-yes' }),
      button(t('back'), back, { id: 'choice-back' })),
  ];
}

// ------------------------------------------------------------------ screen

/** Why the owner is here, and what the program knows about the two versions. */
function explanation() {
  const { choice } = view.choosing;
  const names = [0, 1].map(sideName);
  if (choice.foreign) return t('choice_foreign', { one: names[0], two: names[1] });
  if (choice.same) return t('choice_same');
  if (choice.only !== null) {
    if (copyIsOld(choice)) return t('choice_old_copy');
    return t(choice.only === 0 && choice.sides[1].kind === 'accepted' ? 'choice_one' : 'choice_one_other', { version: names[choice.only] });
  }
  return t('choice_both');
}

function commonLine() {
  const { common, only, foreign, same } = view.choosing.choice;
  if (foreign || same || only !== null) return null;
  if (!common) return t('common_none');
  return common.saved ? t('common_known', { date: saved(common) }) : t('common_many');
}

/** Synchronizations put a copy next to the file. The program compares it and keeps
 *  what is in it, but the file itself is for the owner to move. */
export function copiesNote() {
  const { copies, problems, choice } = view.versions;
  const waits = choice && !choice.foreign && !copyIsOld(choice);
  const again = button(t('copies_again'), () => compare(), { id: 'copies-again' });
  return h('section', { class: 'note', id: 'copies' },
    h('p', {}, t(waits ? 'copies_later' : 'copies_now', { names: copies.map((name) => `«${name}»`).join(', ') })),
    problems.map(({ name, code }) => h('p', {}, t(['wrong_phrase', 'damaged'].includes(code) ? `copy_${code}` : 'copy_other', { name }))),
    h('div', { class: 'actions' }, again));
}

/** The copy has nothing new, so there is nothing to answer: it only has to go. */
const copyIsOld = ({ sides, same, old }) => sides[1].kind === 'copy' && (same || old);

export function choiceScreen() {
  const { choice, plan, fields, asking } = view.choosing;
  if (plan) return summary();
  const { only, foreign, same, sides } = choice;
  const versions = h('ul', { id: 'sides' }, sides.map((side, at) => h('li', {}, h('strong', {}, sideName(at)),
    side.saved ? ` ${t('version_date', { date: saved(side) })}` : null)));
  const about = [
    h('p', { id: 'versions-about' }, explanation()),
    versions,
    commonLine() ? h('p', { class: 'muted', id: 'common' }, commonLine()) : null,
    choice.phrases ? h('p', { class: 'note', id: 'phrases' }, t('choice_phrases')) : null,
  ];
  if (asking !== null) return [...about, askWhole(asking)];
  if (foreign) return [...about, h('div', { class: 'actions' }, wholeButtons([0, 1]))];
  if (!fields) {
    const side = only ?? 0;
    const byFields = () => {
      view.choosing.fields = true;
      redraw('.difference input:not(:disabled)');
    };
    return [...about, ...differences(), staying(),
      copyIsOld(choice) ? null : h('div', { class: 'actions' },
        answerButton(t('whole_accept', { version: sideName(side) }), () => takeWhole(side), { id: 'accept-yes', 'data-whole': side }),
        same ? null : wholeButtons([1 - side]),
        same ? null : button(t('by_fields'), byFields, { id: 'by-fields' }))];
  }
  return [...about, h('p', {}, t('choice_how')), ...differences(), staying(),
    h('div', { class: 'actions' },
      button(t('choice_sum'), sum, { id: 'choice-sum', class: 'primary' })),
    h('section', { class: 'about' }, h('h2', {}, t('whole_title')), h('p', { class: 'muted' }, t('whole_about')),
      h('div', { class: 'actions' }, wholeButtons([0, 1])))];
}

