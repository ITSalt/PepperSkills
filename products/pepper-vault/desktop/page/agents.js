// The agents on servers: who may ask, what for, and the answer of the owner. The
// program decides, and this shows. What is asked lies over every screen.
import { reasonText, t } from './texts.js';
import {
  answerButton, button, byId, call, clearFailure, fieldName, h, isSetting, settingName, FIELDS, PLAIN, say, screen, showFailure, state, strip,
} from './app.js';

/** What the program said last. Null if it was dropped since. */
let known = null;
/** An answer to a question from before the database was locked is dropped. */
let era = 0;
let open = false;
/** The form that is open: of a server or of an action. */
let form = null;
/** What the owner is asked before it is removed. */
let removing = null;
let journal = null;
let project = null;
/** The requests that the owner has seen, until it is told how they ended. */
const followed = new Map();
let ended = [];
/** The deliveries whose end the owner has asked the server for. */
const sought = new Map();
/** The requests whose card the owner has put aside. They go on waiting. */
const aside = new Set();
/** What each part was drawn from. A part that is the same stays as it is. */
const drawn = new Map();
/** What works now: something of the screen, and the answer to a request. One does not
 *  wait for the other. */
const busy = new Set();

async function request(op, values = {}) {
  let answer;
  try {
    answer = await window.__TAURI__.core.invoke('call', { request: { op, ...values } });
  } catch {
    answer = { failure: { code: 'lost', saved: 'no', detail: '' } };
  }
  if (answer.failure) throw answer.failure;
  return answer.ok;
}

/** Ask how things are. */
async function look() {
  const own = era;
  const next = await request('agents_state').catch(() => null);
  if (next && own === era) await take(next);
}

async function take(next) {
  const own = era;
  const complete = Boolean(next.waiting);
  // While a save works, only what the database is not needed for is known.
  if (next.servers && !complete) {
    next.waiting = known?.waiting ?? [];
    next.actions = known?.actions ?? [];
  }
  known = next;
  recall();
  if (complete) follow();
  if (open && next.servers && journal?.last !== next.last) {
    const events = await request('agents_journal', { project }).catch(() => null);
    if (own !== era) return;
    if (events) journal = { ...events, last: next.last };
  }
  draw();
}

/** A later delivery there takes the way back from an earlier one, also from one whose end
 *  is still on the screen. */
function recall() {
  for (const one of ended) {
    if (one.target && known.latest?.find(({ request: id }) => id === one.id)?.target === null) one.target = null;
  }
}

/** What has waited or run and does neither now has ended, and the owner is told how. */
function follow() {
  const now = new Set();
  for (const [id, address] of sought) {
    if (known.unsettled.some((one) => one.request === id)) continue;
    sought.delete(id);
    followed.set(id, address);
  }
  for (const { request: id, address } of [...known.waiting, ...known.running]) {
    now.add(id);
    followed.set(id, address);
  }
  for (const id of aside) if (!known.waiting.some((one) => one.request === id)) aside.delete(id);
  for (const [id, address] of followed) {
    const last = known.latest.find((one) => one.request === id);
    // It has begun after the first of these lists was made.
    if (now.has(id) || ['approved', 'executing'].includes(last?.state)) continue;
    followed.delete(id);
    if (last?.state !== 'denied') ended.push({ id, address, state: last?.state ?? 'unknown', reason: last?.reason ?? '', target: last?.target });
  }
}

/** One action of the owner at a time. */
async function run(action, done = null, lane = 'screen') {
  if (busy.has(lane)) return;
  busy.add(lane);
  clearFailure();
  try {
    await action();
    if (done) say(t(done));
  } catch (failure) {
    if (!failure.code) throw failure;
    showFailure(failure);
    await look();
  } finally {
    busy.delete(lane);
  }
}

const act = (op, values, done, lane) => run(async () => {
  const own = era;
  const next = await request(op, values);
  removing = null;
  if (own === era) await take(next);
}, done, lane);

// ---------------------------------------------------------------- drawing

/** Draw a part anew if it is made of something else than before. The focus stays, but
 *  not in a request: the next one is another question. */
function part(id, from, build) {
  const place = byId(id);
  if (!place) return;
  const key = JSON.stringify(from);
  if (drawn.get(id) === key) return;
  drawn.set(id, key);
  const focused = id !== 'asked' && place.contains(document.activeElement) ? document.activeElement.id : '';
  place.replaceChildren(...build().flat().filter(Boolean));
  if (focused) byId(focused)?.focus();
}

function draw() {
  if (!known) return;
  const { here, accepting, waiting = [] } = known;
  const put = waiting.filter((one) => aside.has(one.request)).map((one) => one.seconds);
  part('agents-line', [open, accepting, waiting.length, put.length > 0], () => [
    put.length ? button('', () => {
      aside.clear();
      draw();
    }, { id: 'asked-back' }) : null,
    // Short next to the other one, so that the line does not grow and move the page.
    button(put.length ? t('agents') : waiting.length ? t('agents_ask', { count: waiting.length }) : t(accepting ? 'agents_on' : 'agents_off'), toggle,
      { id: 'agents-open', class: 'quiet', 'aria-expanded': open ? 'true' : 'false' })]);
  if (put.length) byId('asked-back').textContent = t('asked_back', { time: clock(Math.min(...put)) });
  drawAsked();
  byId('agents').hidden = !open;
  screen.hidden = open;
  if (!open) return;
  part('agents', [here, known.broken ?? null], frame);
  if (!here || (known.broken && !known.servers)) return;
  part('agents-reception', accepting, reception);
  part('agents-work', [known.running, known.unsettled], work);
  part('agents-servers', form?.of === 'server' ? 'form' : [known.servers, removing], servers);
  part('agents-targets', form?.of === 'target' ? 'form' : [known.targets, known.servers.length > 0, removing], targets);
  part('agents-actions', form?.of === 'action' ? 'form' : [known.actions, removing, state.session], actionList);
  part('agents-journal', [journal?.events, journal?.projects, project], journalPart);
}

function toggle() {
  open = !open;
  form = null;
  removing = null;
  journal = null;
  drawn.clear();
  draw();
  if (open) {
    byId('agents-back').focus();
    look();
  } else {
    byId('agents').replaceChildren();
    byId('agents-open').focus();
  }
}

/** Escape leaves the screen, but not a form with something in it. */
export function escapeAgents() {
  if (!open) return false;
  if (!form) toggle();
  return true;
}

function frame() {
  const head = h('header', {}, h('h1', {}, t('agents')), button(t('agents_back'), toggle, { id: 'agents-back' }));
  if (!known.here) return [head, h('p', { id: 'agents-not-here' }, t('agents_not_here'))];
  const broken = known.broken ? h('div', { class: 'note' }, h('p', {}, t('agents_broken')), h('code', {}, known.broken)) : null;
  // The parts are drawn into this frame.
  for (const id of ['reception', 'work', 'servers', 'targets', 'actions', 'journal']) drawn.delete(`agents-${id}`);
  const place = (id) => h('section', { id: `agents-${id}` });
  if (broken && !known.servers) return [head, broken];
  return [head, broken, h('p', {}, t('agents_about')),
    place('reception'), place('work'), place('servers'), place('targets'), place('actions'), place('journal')];
}

function reception() {
  const { accepting } = known;
  return [
    h('h2', {}, t(accepting ? 'reception_on' : 'reception_off')),
    h('p', { class: 'muted' }, t('reception_about')),
    h('div', { class: 'actions' }, button(t(accepting ? 'reception_stop' : 'reception_start'),
      () => act(accepting ? 'agents_stop' : 'agents_start', {}, accepting ? 'reception_stopped' : 'reception_started'),
      { id: 'agents-switch', class: 'primary' })),
  ];
}

const time = (at) => new Date(at * 1000).toLocaleString(document.documentElement.lang);
const from = (one) => (one.server ? t('asked_server', { server: one.server, account: one.account }) : one.account);

function work() {
  const { running, unsettled } = known;
  return [
    running.length ? h('h2', {}, t('running')) : null,
    running.length ? h('ul', {}, running.map((one) => h('li', {}, h('code', {}, one.address), ` ${from(one)}`))) : null,
    unsettled.length ? h('h2', {}, t('unsettled')) : null,
    unsettled.some((one) => !delivers(one)) ? h('p', {}, t('unsettled_about')) : null,
    unsettled.length ? h('ul', { id: 'unsettled' }, unsettled.map((one) => h('li', {},
      h('p', {}, h('code', {}, one.address), ` ${time(one.at)}. ${from(one)}`),
      delivers(one) ? askServer(one) : null,
      // The server knows more than the owner, so it is asked first.
      delivers(one) && !one.check?.reason ? null : h('div', { class: 'actions' }, [true, false].map((succeeded) => answerButton(t(succeeded ? 'settle_done' : 'settle_not'),
        () => act('agents_settle', { request: one.request, succeeded }, 'settled'),
        { class: null, 'data-settle': succeeded ? 'done' : 'not' })))))) : null,
  ];
}

const delivers = (one) => one.operation === 'deploy.env';

/** Ask the receiver how a delivery has ended. */
function askServer({ request: id, address, check }) {
  const ask = () => {
    sought.set(id, address);
    act('agents_find_out', { request: id });
  };
  return [
    h('p', {}, t('unsettled_deploy')),
    check?.reason ? h('p', { 'data-check-said': '' }, `${reasonText(check.reason)} ${t('unsettled_ask')}`) : null,
    h('div', { class: 'actions' }, button(t(check?.doing ? 'finding_out' : 'find_out'), ask, { 'data-find-out': id, class: 'primary', disabled: Boolean(check?.doing) })),
  ];
}

// ---------------------------------------------------------------- servers

function input(id, label, attributes = {}, tag = 'input') {
  return h('div', { class: 'field' }, h('label', { for: id }, label), h(tag, { id, ...PLAIN, ...attributes }));
}

/** Ask in the place of the buttons before something is removed. */
function question(text, action) {
  return h('div', { class: 'actions' }, h('p', { role: 'alert' }, text),
    answerButton(t('agents_remove'), action, { id: 'agents-remove-yes' }),
    button(t('cancel'), () => {
      removing = null;
      draw();
    }, { id: 'agents-remove-no' }));
}

const askRemoval = (what) => () => {
  removing = what;
  draw();
  byId('agents-remove-no').focus();
};

function servers() {
  if (form?.of === 'server') return serverForm();
  const row = (server) => {
    const { name, address, port, account, link, trouble, doing, installed } = server;
    const command = `ssh ${port ? `-p ${port} ` : ''}${account}@${address}`;
    const failed = installed && installed !== 'done';
    const wants = failed || ['not_installed', 'other_version', 'command'].includes(trouble);
    const what = `server ${name}`;
    return h('li', { 'data-server': name },
      h('h3', {}, name),
      h('p', { class: 'muted' }, `${account}@${address}${port ? `:${port}` : ''}`),
      h('p', { 'data-link': link }, t(doing ? `server_${doing}` : `link_${link}`)),
      doing || !trouble ? null : h('p', {}, t(`trouble_${trouble}`, { command })),
      doing || !failed ? null : h('p', {}, t('install_failed'), ' ', installed === 'late' ? t('install_late') : t(`trouble_${installed}`, { command })),
      h('p', { class: 'muted' }, server.actions.length ? t('server_actions', { actions: server.actions.join(', ') }) : t('server_no_actions')),
      removing === what
        ? question(t('server_remove_ask', { name }), () => act('agents_server_remove', { name }, 'server_removed'))
        : h('div', { class: 'actions' },
          button(t('server_check'), () => act('agents_server_check', { name }), { 'data-check': name, disabled: Boolean(doing) }),
          wants ? button(t('server_install'), () => act('agents_server_install', { name }), { 'data-install': name, disabled: Boolean(doing), class: 'primary' }) : null,
          button(t('agents_remove'), askRemoval(what), { 'data-remove': name, disabled: Boolean(doing) })));
  };
  return [
    h('h2', {}, t('servers')),
    known.servers.length ? h('ul', {}, known.servers.map(row)) : h('p', { class: 'muted' }, t('servers_none')),
    h('div', { class: 'actions' }, button(t('server_add'), () => {
      form = { of: 'server' };
      draw();
      byId('server-name').focus();
    }, { id: 'server-add' })),
  ];
}

function closeForm(focus) {
  form = null;
  draw();
  byId(focus)?.focus();
}

function serverForm() {
  const submit = (event) => {
    event.preventDefault();
    const value = (id) => byId(id).value.trim();
    run(async () => {
      const own = era;
      const next = await request('agents_server_add', {
        name: value('server-name'), address: value('server-address'),
        port: value('server-port') ? Number(value('server-port')) : null, account: value('server-account'),
      });
      form = null;
      if (own === era) await take(next);
      byId('server-add')?.focus();
    }, 'server_added');
  };
  return [h('form', { onsubmit: submit },
    h('h2', {}, t('server_add')),
    h('p', { class: 'muted' }, t('server_about')),
    input('server-name', t('server_name'), { required: true, maxlength: 48 }),
    input('server-address', t('server_address'), { required: true }),
    input('server-port', t('server_port'), { type: 'number', min: 1, max: 65535 }),
    input('server-account', t('server_account'), { required: true }),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', id: 'server-save', tabindex: 0 }, t('server_add')),
      button(t('cancel'), () => closeForm('server-add'), { id: 'server-cancel' })))];
}

// ---------------------------------------------------------------- targets

const whyText = (word, name = null) => (name ? t(`why_${word}_named`, { name: settingName(name) }) : t(`why_${word}`));

function targets() {
  if (form?.of === 'target') return targetForm();
  const row = (target) => {
    const { id, name, server, file, service, ready, doing, trouble, checked, command } = target;
    const own = known.servers.find((one) => one.name === server);
    const login = own ? `ssh ${own.port ? `-p ${own.port} ` : ''}${own.account}@${own.address}` : 'ssh';
    const what = `target ${id}`;
    const line = `line-${id}`;
    const connect = (event) => {
      event.preventDefault();
      act('agents_target_line', { id, line: byId(line).value }, 'target_connected');
    };
    const said = trouble ? [trouble === 'command' ? t('target_command') : t(`trouble_${trouble}`, { command: login })]
      : !ready ? [] : !checked ? [t('target_unchecked')] : checked === 'fine' ? [t('target_fine')] : [t('target_not_fine'), ' ', whyText(checked)];
    return h('li', { 'data-target': name },
      h('h3', {}, `${name}: ${server}`),
      h('p', { class: 'muted' }, exact(file), ` ${t('target_service')}: ${service}`),
      doing ? h('p', { 'data-doing': doing }, t(`target_${doing}`)) : h('p', { 'data-checked': checked ?? '' }, ...said),
      doing || ready || !command ? null : [
        h('p', {}, t('target_step_command', { login })),
        h('p', {}, h('code', { class: 'exact', 'data-command': name }, command)),
        h('form', { onsubmit: connect },
          h('p', {}, t('target_step_line')),
          input(line, t('target_line'), { required: true, rows: 3, 'data-line': name }, 'textarea'),
          h('div', { class: 'actions' }, h('button', { type: 'submit', class: 'primary', tabindex: 0, 'data-connect': name }, t('target_connect')))),
      ],
      removing === what
        ? question(t('target_remove_ask', { name }), () => act('agents_target_remove', { id }, 'target_removed'))
        : h('div', { class: 'actions' },
          ready ? button(t('server_check'), () => act('agents_target_check', { id }), { 'data-check-target': name, disabled: Boolean(doing) }) : null,
          !ready && !command ? button(t('target_retry'), () => act('agents_target_prepare', { id }), { 'data-prepare': name, disabled: Boolean(doing), class: 'primary' }) : null,
          button(t('agents_remove'), askRemoval(what), { 'data-remove': id, disabled: Boolean(doing) })));
  };
  const none = !known.servers.length;
  return [
    h('h2', {}, t('targets')),
    h('p', { class: 'muted' }, t('targets_about'), none ? ` ${t('targets_no_server')}` : ''),
    known.targets.length ? h('ul', {}, known.targets.map(row)) : null,
    h('div', { class: 'actions' }, button(t('target_add'), () => {
      form = { of: 'target' };
      draw();
      byId('target-server').focus();
    }, { id: 'target-add', disabled: none })),
  ];
}

function targetForm() {
  const submit = (event) => {
    event.preventDefault();
    const value = (id) => byId(id).value.trim();
    run(async () => {
      const own = era;
      const next = await request('agents_target_add', {
        server: byId('target-server').value, name: value('target-name'), service: value('target-service'), file: value('target-file'),
      });
      form = null;
      if (own === era) await take(next);
      byId('target-add')?.focus();
    });
  };
  return [h('form', { onsubmit: submit },
    h('h2', {}, t('target_add')),
    h('div', { class: 'field' }, h('label', { for: 'target-server' }, t('target_server')),
      h('select', { id: 'target-server' }, known.servers.map(({ name }) => h('option', { value: name }, name)))),
    input('target-name', t('target_name'), { required: true, maxlength: 29 }),
    h('p', { class: 'muted' }, t('target_name_about')),
    input('target-service', t('target_service'), { required: true }),
    input('target-file', t('target_file'), { required: true }),
    h('p', { class: 'muted' }, t('target_file_about')),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', id: 'target-save', tabindex: 0 }, t('target_add')),
      button(t('cancel'), () => closeForm('target-add'), { id: 'target-cancel' })))];
}

// ---------------------------------------------------------------- actions

function entryText({ entry, base, exposed }) {
  if (exposed) return t('entry_exposed');
  if (!entry) return t('entry_closed', { base });
  const title = entry.title === null ? t('title_hidden') : entry.title || t('untitled');
  const login = entry.username === null ? t('hidden') : entry.username;
  return [...entry.groups, title].join(' / ') + (login ? ` (${login})` : '') + `. ${t('entry_base', { base })}`;
}

const SIGNS = { '\n': '\\n', '\r': '\\r', '\t': '\\t' };

/** What cannot be seen in a text, or looks like a space and is none, gets a sign. */
const marked = (text) => text.split(/((?! )[\p{C}\p{Z}\p{Default_Ignorable_Code_Point}\u2800])/u).map((piece, at) => (at % 2
  ? h('span', { class: 'sign' }, SIGNS[piece] ?? `U+${piece.codePointAt(0).toString(16).toUpperCase().padStart(4, '0')}`) : piece));

/** A text as it is, with every space and with its beginning and its end. */
const exact = (text) => h('code', { class: 'exact' }, marked(text));

/** A text of the page with elements in its places. */
const filled = (key, places) => t(key, Object.fromEntries(Object.keys(places).map((name) => [name, `{${name}}`]))).split(/\{(\w+)\}/).map((piece, at) => (at % 2 ? places[piece] : piece));

const row = (label, ...content) => h('div', { class: 'row' }, h('dt', {}, label), h('dd', {}, ...content));
const shownField = (name) => (FIELDS.includes(name) ? fieldName(name) : exact(fieldName(name)));

/** The one request that a call sends. Only the key is not shown. */
function aboutCall({ call: { url, authorization, accepted, private: inside, field: name }, ...action }) {
  const [way, own] = authorization === 'bearer' ? ['bearer', null] : Object.entries(authorization)[0];
  const field = shownField(name);
  const key = {
    bearer: () => filled('key_header', { field, header: exact('Authorization: Bearer') }),
    header: () => filled('key_header', { field, header: exact(`${own}:`) }),
    basic: () => filled('key_basic', { field, header: exact('Authorization: Basic'), user: own ? exact(own) : h('span', {}, exact(own), ` ${t('argument_empty')}`) }),
  }[way]();
  return [
    row(t('call_request'), exact(`GET ${url}`)),
    row(t('call_key'), h('span', { 'data-key': way }, key)),
    row(t('call_accepted'), accepted.length ? accepted.join(', ') : t('accepted_all')),
    row(t('call_place'), t(inside ? 'place_private' : 'place_public')),
    row(t('action_entry'), h('span', { class: 'spaces' }, marked(entryText(action)))),
  ];
}

/** The file that a delivery replaces. What changes in it, the plan says. */
function aboutDeploy({ deploy: { target, settings }, plan, ...action }) {
  const prod = action.environment === 'prod';
  return [
    row(t('action_environment'), h(prod ? 'strong' : 'span', { 'data-environment': action.environment, class: prod ? 'note' : null }, t(prod ? 'place_prod' : 'place_stage'))),
    target ? row(t('target_server'), t('target_at', target)) : row(t('target_server'), t('target_gone')),
    target ? row(t('target_file'), exact(target.file)) : null,
    target ? row(t('target_service'), exact(target.service)) : null,
    row(t('action_entry'), h('span', { class: 'spaces' }, marked(entryText(action)))),
    plan || !settings ? null : row(t('settings'), settings.length ? settings.join(', ') : t('settings_none')),
  ].filter(Boolean);
}

/** What changes in the file, by name, or why nobody can tell. */
function planned({ request: id, plan }) {
  if (plan.state === 'asking') return h('p', { id: 'asked-plan', 'data-plan': 'asking' }, t('plan_asking'));
  if (plan.state !== 'ready') {
    return h('div', { id: 'asked-plan', class: 'note', 'data-plan': plan.state },
      h('p', {}, t(`plan_${plan.state}`), plan.reason ? ` ${whyText(plan.reason, plan.name)}` : ''),
      h('div', { class: 'actions' }, button(t('plan_retry'), () => act('agents_plan', { request: id }, null, 'answer'), { id: 'asked-retry' })));
  }
  const names = (kind) => h('ul', { 'data-names': kind }, plan[kind].map((name) => h('li', {}, h('code', {}, name))));
  return h('div', { id: 'asked-plan', 'data-plan': 'ready' },
    ['added', 'overwritten'].map((kind) => [h('h3', {}, t(`plan_${kind}`, { count: plan[kind].length })), plan[kind].length ? names(kind) : null]).flat(),
    h('div', { class: plan.removed.length ? 'note' : null },
      h('h3', {}, t('plan_removed', { count: plan.removed.length })),
      plan.removed.length ? [h('p', {}, t('plan_removed_about')), names('removed')] : null));
}

/** Everything that an action does, in the list and in a request alike. */
function about(action) {
  if (action.deploy) return aboutDeploy(action);
  if (action.call) return aboutCall(action);
  const { program, arguments: words, fields } = action;
  return [
    row(t('action_program'), exact(program)),
    words.length ? row(t('action_arguments'), h('ul', { 'data-arguments': '' }, words.map((word) => h('li', {}, exact(word),
      word ? null : h('span', { class: 'muted' }, ` ${t('argument_empty')}`))))) : null,
    row(t('action_entry'), h('span', { class: 'spaces' }, marked(entryText(action)))),
    row(t('action_fields'), h('ul', {}, fields.map(({ name, variable }) => {
      const field = shownField(name);
      return h('li', {}, variable === null ? filled('field_input', { field }) : filled('field_variable', { field, variable: exact(variable) }));
    }))),
  ].filter(Boolean);
}

function actionList() {
  if (form?.of === 'action') return actionForm();
  const closed = state.session !== 'open';
  const row = (action) => {
    const { address } = action;
    const what = `action ${address}`;
    return h('li', { 'data-action': address },
      h('h3', {}, address),
      h('dl', {}, about(action)),
      removing === what
        ? question(t('action_remove_ask'), () => act('agents_action_remove', { address }, 'action_removed'))
        : h('div', { class: 'actions' },
          button(t('edit'), () => startAction(action), { 'data-edit': address, disabled: closed }),
          button(t('agents_remove'), askRemoval(what), { 'data-remove': address })));
  };
  return [
    h('h2', {}, t('actions')),
    h('p', { class: 'muted' }, t(closed ? 'actions_closed' : 'actions_about')),
    known.actions.length ? h('ul', {}, known.actions.map(row)) : null,
    h('div', { class: 'actions' }, button(t('action_add'), () => startAction(null), { id: 'action-add', disabled: closed })),
  ];
}

function startAction(action) {
  form = {
    of: 'action', action, entry: action?.entry ? action.id : null, fields: [], program: null, environment: action?.environment ?? 'dev',
    servers: new Set(known.servers.filter((server) => (action ? server.actions.includes(action.address) : known.servers.length === 1)).map(({ name }) => name)),
  };
  draw();
  byId('action-project').focus();
  attempt(find(''));
  if (form.entry) attempt(chooseEntry(form.entry));
}

/** A question that nobody waits for. */
const attempt = (answer) => answer.catch((failure) => {
  if (!failure.code) throw failure;
  showFailure(failure);
});

/** A question about the database. One that is late has no answer. */
const asked = (op, values) => call(op, values).catch((error) => {
  if (error.failure && error.message !== 'late') throw error.failure;
  return null;
});

let finding = 0;

async function find(query) {
  const own = ++finding;
  const list = await asked('list', { group: null, query });
  const box = byId('action-entry');
  if (!list || !box || own !== finding) return;
  box.replaceChildren(...list.rows.map(({ id, title, username }) => h('option', { value: id, selected: id === form.entry },
    (title === null ? t('title_hidden') : title || t('untitled')) + (username ? ` (${username})` : ''))));
}

/** The form has no fields until those of this entry are there. An answer about an entry
 *  that is not chosen any more changes nothing. */
async function chooseEntry(id) {
  const own = form;
  Object.assign(own, { entry: id, fields: null, keys: null, settings: null });
  drawFields();
  const entry = await asked('entry', { id });
  if (!entry || form !== own || own.entry !== id || own.fields) return;
  own.fields = entry.fields.map(({ name }) => name);
  // The program refuses any other field: it would show the key in the open.
  own.keys = entry.fields.filter(({ name, secret }) => secret && !['Title', 'UserName', 'URL'].includes(name)).map(({ name }) => name);
  own.settings = entry.fields.filter(({ name, value, secret }) => isSetting(name) || (name === 'URL' && (secret || value))).map(({ name }) => name).sort();
  drawFields();
}

/** The name of a variable that suits a field. */
const variableOf = (name) => name.toUpperCase().replace(/[^A-Z0-9]+/g, '_').replace(/^[^A-Z]+|_+$/g, '') || 'VALUE';

function drawFields() {
  const same = form.action?.id === form.entry;
  const chosen = (same && form.action.fields) || [];
  byId('action-save').disabled = !form.fields;
  const key = (same && form.action.call?.field) || 'Password';
  byId('deploy-settings').textContent = !form.settings ? '' : form.settings.length ? t('deploy_settings', { names: form.settings.join(', ') }) : t('deploy_no_settings');
  byId('deploy-url').hidden = !form.settings?.includes('URL');
  byId('call-no-field').hidden = !form.keys || form.keys.length > 0;
  byId('call-field').replaceChildren(...(form.keys ?? []).map((name) => h('option', { value: name, selected: name === key }, fieldName(name))));
  byId('action-chosen').replaceChildren(...(form.fields ?? []).map((name, index) => {
    const former = chosen.find((one) => one.name === name);
    const variable = former?.variable ?? variableOf(name);
    return h('li', { 'data-field': name },
      h('label', { class: 'check' }, h('input', { type: 'checkbox', id: `field-${index}`, checked: Boolean(former) }), fieldName(name)),
      h('select', { id: `how-${index}`, 'aria-label': t('field_how', { field: fieldName(name) }) },
        h('option', { value: 'variable', selected: former?.variable !== null }, t('how_variable')),
        h('option', { value: 'input', selected: former?.variable === null }, t('how_input'))),
      h('input', { id: `variable-${index}`, ...PLAIN, value: variable, 'aria-label': t('field_variable_name', { field: fieldName(name) }) }));
  }));
}

function drawProgram() {
  const { program, fingerprint } = form.program ?? form.action ?? {};
  byId('action-program').replaceChildren(...(program
    ? [h('p', {}, exact(program)), h('p', { class: 'muted' }, t('fingerprint'), ' ', h('code', {}, fingerprint))]
    : [h('p', { class: 'muted' }, t('program_none'))]));
}

/** One argument in a line, also an empty one. The end of the last line is none. */
const words = (text) => text.replace(/\n$/, '').split('\n').slice(text ? 0 : 1);
const lines = (all) => all.join('\n') + (all.at(-1) === '' ? '\n' : '');

/** Where each kind of action is allowed. */
const PLACES = { program: ['dev', 'stage'], call: ['stage'], deploy: ['stage', 'prod'] };
const kindOf = (action) => (action?.call ? 'call' : action?.deploy ? 'deploy' : 'program');

/** Show the parts of the form for this kind of action. */
function drawKind() {
  const kind = byId('action-kind').value;
  for (const one of Object.keys(PLACES)) byId(`for-${one}`).hidden = one !== kind;
  const environment = byId('action-environment');
  // The choice of the owner comes back with the kind that has it.
  if (environment.options.length > 1) form.environment = environment.value;
  environment.replaceChildren(...PLACES[kind].map((name) => h('option', { value: name, selected: name === form.environment }, name)));
  environment.disabled = PLACES[kind].length === 1;
  const way = byId('call-way').value;
  byId('call-name').parentElement.hidden = way === 'bearer';
  byId('call-name').previousElementSibling.textContent = t(way === 'basic' ? 'call_user' : 'call_header');
}

function typedCall(value) {
  const accepted = value('call-accepted').split(/[\s,;]+/).filter(Boolean).map(Number);
  // The program tells which statuses there are, but it takes only whole numbers.
  if (!accepted.every((status) => Number.isInteger(status) && status >= 0 && status < 1000)) throw { code: 'agents_statuses', saved: 'no', detail: '' };
  const way = value('call-way');
  return {
    url: value('call-url').trim(), authorization: way === 'bearer' ? way : { [way]: value('call-name').trim() },
    accepted, private: byId('call-private').checked, field: value('call-field'),
  };
}

function callPart(call) {
  const way = !call || call.authorization === 'bearer' ? 'bearer' : Object.keys(call.authorization)[0];
  const choice = (name) => h('option', { value: name, selected: name === way }, t(`way_${name}`));
  return h('fieldset', { id: 'for-call' }, h('legend', {}, t('kind_call')),
    input('call-url', t('call_url'), { value: call?.url ?? '' }),
    h('p', { class: 'muted' }, t('call_url_about')),
    h('div', { class: 'field' }, h('label', { for: 'call-field' }, t('call_field')), h('select', { id: 'call-field' }),
      h('p', { id: 'call-no-field', hidden: true }, t('call_no_field'))),
    h('div', { class: 'field' }, h('label', { for: 'call-way' }, t('call_way')),
      h('select', { id: 'call-way', onchange: drawKind }, ['bearer', 'header', 'basic'].map(choice))),
    input('call-name', t('call_header'), { value: call?.authorization?.[way] ?? '' }),
    input('call-accepted', t('call_accepted_form'), { value: call?.accepted.join(', ') ?? '' }),
    h('label', { class: 'check' }, h('input', { type: 'checkbox', id: 'call-private', checked: Boolean(call?.private) }), t('call_private')),
    h('p', { class: 'muted' }, t('call_private_about')));
}

function deployPart(deploy) {
  const ready = known.targets.filter((one) => one.ready);
  return h('fieldset', { id: 'for-deploy' }, h('legend', {}, t('kind_deploy')),
    h('div', { class: 'field' }, h('label', { for: 'deploy-target' }, t('deploy_target')),
      h('select', { id: 'deploy-target' }, ready.map(({ id, name, server, file }) => h('option', { value: id, selected: id === deploy?.id }, `${name}: ${server}, ${file}`)))),
    ready.length ? null : h('p', { id: 'deploy-no-target' }, t('deploy_no_target')),
    h('p', { id: 'deploy-settings' }),
    h('p', { id: 'deploy-url', hidden: true }, t('deploy_url')),
    h('p', { class: 'muted' }, t('deploy_about')));
}

function actionForm() {
  const own = form;
  const { action } = own;
  const choose = () => run(async () => {
    const picked = await request('agents_program');
    if (picked && form === own) {
      form.program = picked;
      drawProgram();
    }
  });
  const submit = (event) => {
    event.preventDefault();
    const value = (id) => byId(id).value;
    const kind = value('action-kind');
    const fields = kind !== 'program' ? [] : form.fields.map((name, index) => ({ name, index })).filter(({ index }) => byId(`field-${index}`).checked)
      .map(({ name, index }) => ({ name, variable: value(`how-${index}`) === 'variable' ? value(`variable-${index}`).trim() : null }));
    run(async () => {
      const before = era;
      const next = await request('agents_action_save', {
        former: action?.address ?? null,
        project: value('action-project').trim(), environment: value('action-environment'), name: value('action-name').trim(),
        entry: form.entry ?? '', call: kind === 'call' ? typedCall(value) : null, target: kind === 'deploy' ? value('deploy-target') : null,
        fields, program: form.program?.number ?? null, arguments: words(value('action-arguments')),
        servers: known.servers.map(({ name }) => name).filter((name) => form.servers.has(name)),
      });
      if (form === own) form = null;
      if (before === era) await take(next);
      byId('action-add')?.focus();
    }, 'action_saved');
  };
  const section = [h('form', { onsubmit: submit },
    h('h2', {}, t(action ? 'action_edit' : 'action_add')),
    h('div', { class: 'field' }, h('label', { for: 'action-kind' }, t('action_kind')),
      h('select', { id: 'action-kind', onchange: drawKind }, Object.keys(PLACES).map((name) => h('option', { value: name, selected: name === kindOf(action) }, t(`kind_${name}`))))),
    h('p', { class: 'muted' }, t('action_address')),
    input('action-project', t('action_project'), { required: true, value: action?.project ?? '' }),
    h('div', { class: 'field' }, h('label', { for: 'action-environment' }, t('action_environment')),
      h('select', { id: 'action-environment' })),
    input('action-name', t('action_name'), { required: true, value: action?.name ?? '' }),
    input('action-search', t('action_search'), { type: 'search', oninput: (event) => attempt(find(event.target.value)) }),
    h('div', { class: 'field' }, h('label', { for: 'action-entry' }, t('action_entry')),
      h('select', { id: 'action-entry', size: 6, onchange: (event) => attempt(chooseEntry(event.target.value)) })),
    callPart(action?.call),
    deployPart(action?.deploy),
    h('div', { id: 'for-program' },
      h('fieldset', {}, h('legend', {}, t('action_fields')), h('p', { class: 'muted' }, t('fields_about')), h('ul', { id: 'action-chosen' })),
      h('div', { class: 'field' }, h('strong', {}, t('action_program')), h('div', { id: 'action-program' }),
        h('div', { class: 'actions' }, button(t('program_choose'), choose, { id: 'action-choose' })),
        h('p', { class: 'muted' }, t('program_about'))),
      input('action-arguments', t('action_arguments_form'), { rows: 3, value: lines(action?.arguments ?? []) }, 'textarea'),
      h('p', { class: 'muted' }, t('arguments_about'))),
    h('fieldset', {}, h('legend', {}, t('action_servers')),
      known.servers.length ? known.servers.map(({ name }) => h('label', { class: 'check' },
        h('input', {
          type: 'checkbox', checked: form.servers.has(name), 'data-allow': name,
          onchange: (event) => form.servers[event.target.checked ? 'add' : 'delete'](name),
        }), name)) : h('p', { class: 'muted' }, t('servers_none')),
      h('p', { class: 'muted' }, t('action_servers_about'))),
    h('div', { class: 'actions' },
      h('button', { type: 'submit', class: 'primary', id: 'action-save', tabindex: 0 }, t('save')),
      button(t('cancel'), () => closeForm('action-add'), { id: 'action-cancel' })))];
  queueMicrotask(() => {
    if (form?.of !== 'action') return;
    drawProgram();
    drawKind();
  });
  return section;
}

// ---------------------------------------------------------------- journal

function journalPart() {
  if (!journal) return [];
  const row = (one) => {
    const who = one.request ? `${from(one)}. ${t('asked_task', { task: one.task })}` : '';
    return h('li', {},
      h('p', {}, h('span', { class: 'muted' }, time(one.at)), ' ', h('code', {}, one.address), ' ',
        one.state ? h('strong', {}, t(`state_${one.state}`)) : '', ` ${reasonText(one.reason)}`),
      who ? h('p', { class: 'muted' }, who) : null,
      one.fields ? h('p', { class: 'muted' }, t('journal_fields', { fields: one.fields.map(fieldName).join(', ') })) : null);
  };
  return [
    h('h2', {}, t('journal')),
    h('div', { class: 'actions' }, h('label', { for: 'journal-project' }, t('action_project')),
      h('select', {
        id: 'journal-project',
        onchange: (event) => {
          project = event.target.value || null;
          journal = null;
          run(look);
        },
      }, h('option', { value: '' }, t('journal_all')), journal.projects.map((name) => h('option', { value: name, selected: name === project }, name)))),
    journal.events.length ? h('ul', { id: 'journal' }, journal.events.map(row)) : h('p', { class: 'muted' }, t('journal_none')),
  ];
}

// ---------------------------------------------------------------- a request

const clock = (seconds) => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;

/** One request at a time, so that no answer ever moves under the pointer. It takes no
 *  focus: whoever types goes on typing. */
function drawAsked() {
  const { waiting = [], running = [] } = known;
  const first = waiting.find((one) => !aside.has(one.request));
  // Another plan is another question: its answer has to wait like that of a new request.
  part('asked', first ? [first.request, first.plan] : running.length ? running.map((one) => one.request) : ended, () => {
    if (first) return askedCard(first);
    if (running.length) {
      return [h('h2', {}, t('running')), running.map((one) => h('p', {}, h('code', {}, one.address))), h('p', { class: 'muted' }, t('running_about'))];
    }
    if (!ended.length) return [];
    return [h('h2', {}, t('ended')),
      ended.map((one) => h('p', { 'data-ended': one.state }, h('code', {}, one.address), ' ', h('strong', {}, t(`state_${one.state}`)), ` ${reasonText(one.reason)}`,
        one.target ? h('span', { 'data-restore': one.target.name }, ` ${t('delivery_restore', one.target)}`) : null)),
      h('div', { class: 'actions' }, button(t('close'), () => {
        ended = [];
        draw();
      }, { id: 'ended-close' }))];
  });
  if (!first) return;
  byId('asked-time').textContent = t('asked_time', { time: clock(first.seconds) });
  byId('asked-more').textContent = waiting.length > 1 ? t('asked_more', { count: waiting.length - 1 }) : '';
}

function askedCard(one) {
  const { request: id } = one;
  const deny = () => act('agents_deny', { request: id }, 'asked_denied', 'answer');
  const allow = one.plan && one.plan.state !== 'ready' ? button(t('asked_allow'), null, { id: 'asked-yes', disabled: true }) : answerButton(t('asked_allow'), () => act('agents_approve', { request: id, plan: one.plan?.number ?? null }, null, 'answer'), {
    id: 'asked-yes', 'aria-describedby': 'asked-note',
    // Return is pressed too easily. The space bar and the pointer allow.
    onkeydown: (event) => { if (event.key === 'Enter') event.preventDefault(); },
  });
  const putAside = () => {
    aside.add(id);
    draw();
    byId('asked-back')?.focus();
  };
  return [
    h('header', {}, h('h2', {}, t('asked')), button(t('asked_aside'), putAside, { id: 'asked-aside' })), h('p', { id: 'asked-more', class: 'muted' }),
    h('p', {}, h('code', { class: 'address' }, one.address)),
    h('dl', {}, about(one),
      h('div', { class: 'row' }, h('dt', {}, t('asked_from')), h('dd', {}, from(one),
        one.verified ? null : h('p', { id: 'asked-unverified', class: 'note' }, t('asked_unverified', { task: one.task, attempt: one.attempt }))))),
    one.plan ? planned(one) : null,
    h('p', { id: 'asked-note', class: 'muted' }, t(one.exposed ? 'asked_exposed' : !one.entry ? 'asked_no_entry' : one.call ? 'asked_note_call' : one.deploy ? 'asked_note_deploy' : 'asked_note')),
    h('p', { id: 'asked-time', 'aria-live': 'off' }),
    h('div', { class: 'actions' }, button(t('asked_deny'), deny, { id: 'asked-no' }), one.entry ? allow : null),
  ];
}

/** Escape refuses, but only from inside the request. */
function escapeAsked(event) {
  if (event.key !== 'Escape') return;
  event.preventDefault();
  event.stopPropagation();
  (byId('asked-no') ?? byId('ended-close'))?.click();
}

// ---------------------------------------------------------------- from outside

/** After a change of the screen or of the language. What is typed stays. */
export function drawAgents() {
  for (const id of [...drawn.keys()]) {
    if (!form || !(id === 'agents' || id === `agents-${form.of}s`)) drawn.delete(id);
  }
  if (known) draw();
  else look();
}

/** The database is locked: names of its entries go too, and the owner sees the screen
 *  for the passphrase. How a request has ended is told all the same. */
export function dropAgents() {
  era += 1;
  open = false;
  byId('agents').hidden = true;
  screen.hidden = false;
  known = null;
  form = null;
  removing = null;
  journal = null;
  drawn.clear();
  for (const id of ['asked', 'agents']) strip(byId(id));
  // Until the next answer draws them anew these buttons do nothing, and look so.
  for (const one of byId('agents-line')?.querySelectorAll('button') ?? []) one.disabled = true;
}

/** The program calls this when an agent asks, since the timers of a hidden page are slow. */
window.pepperVaultAsked = look;

async function lookAlways() {
  if (!known || known.accepting || open || followed.size || sought.size) await look();
  setTimeout(lookAlways, 1000);
}

export function startAgents() {
  byId('asked').addEventListener('keydown', escapeAsked);
  lookAlways();
}
