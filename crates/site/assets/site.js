// Every page can be read without this. It makes them live, and it is the only one that can do something:
// the person's token is in the storage of this site, where no other page gets at it.
const $ = (sel, el = document) => el.querySelector(sel), $$ = (sel, el = document) => [...el.querySelectorAll(sel)];
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const still = calm || new URLSearchParams(location.search).has('still');
const make = (html) => { const t = document.createElement('template'); t.innerHTML = html; return t.content.firstElementChild; };

/** What gives life to a part of the page: runs now, and again for each part that is replaced. */
const lives = [], live = (f) => { lives.push(f); f(document); };

// --- What changed comes as HTML, and replaces its part of the page ---
const born = new WeakMap(), remember = (el) => $$('[data-key]', el).forEach((k) => born.set(k, k.outerHTML));
const keyed = (key, el) => $(`[data-key="${CSS.escape(key)}"]`, el);
remember(document);
function swap(name, html) {
  const old = document.getElementById(name), fresh = make(html);
  // The page is another one now. What somebody writes here comes first.
  if (!old) return isWriting() || location.reload();
  if (old.dataset.v !== fresh.dataset.v) put(old, fresh);
}
const isWriting = () => $$('textarea, input').some((field) => field.value !== field.defaultValue);
/** Puts `fresh` in the place of `old`. Whoever reads or types there, or has opened something, stays where they are. */
function put(old, fresh) {
  const active = old.contains(document.activeElement) && document.activeElement, around = active && active.closest('[data-key]');
  const nth = around && $$(active.localName, around).indexOf(active);
  // What begins nearest to a third of the window, and how far from it. At the top of a page one sees what is new.
  const top = (el) => el.getBoundingClientRect().top - innerHeight / 3;
  const near = scrollY ? $$('.part :is([data-key], .line)').filter((el) => el.checkVisibility()).map((el) => [el, top(el)]).sort(([, a], [, b]) => Math.abs(a) - Math.abs(b)) : [];
  const then = (el) => (el.isConnected ? el : el.id ? $(`#${CSS.escape(el.id)}`, fresh) : keyed(el.dataset.key, fresh));
  const chosen = $$('input:checked', old);   // the same choice in `fresh` takes it from them
  remember(fresh);
  old.after(fresh);
  // Whatever goes wrong here, nothing stands there twice: `fresh` is whole without it.
  try { keep(old, fresh); } catch (e) { console.error(e); }
  old.remove();
  chosen.forEach((input) => { input.checked = true; });
  const [read, was] = near.find(([el]) => then(el)) ?? [];
  if (read) scrollBy({ top: top(then(read)) - was, behavior: 'instant' });
  // The same thing as before, never just the next button: a space would press it.
  const now = around && !fresh.contains(document.activeElement) && keyed(around.dataset.key, fresh);
  if (now) $$(active.localName, now)[nth]?.focus({ preventScroll: true });
  lives.forEach((f) => f(fresh));
}
/** What stayed the same isn't touched: a scene goes on playing. */
function keep(old, fresh) {
  for (const el of $$('[data-key]', fresh)) {
    const same = keyed(el.dataset.key, old);
    if (!same) { if (old.matches('.part')) el.classList.add('fresh'); continue; }
    if (born.get(same) !== born.get(el)) continue;
    if (el.parentNode.moveBefore) el.parentNode.moveBefore(same, el); else el.before(same);
    el.remove();
  }
  // What somebody has opened stays open. Done after moves so an unchanged fold moves whole, and a changed
  // fold carries over its loaded list only when that list is really there (never while still mid-fetch).
  $$('details[open]', old).forEach((opened) => {
    const at = opened.closest('[data-key]'), same = at && keyed(at.dataset.key, fresh);
    // When the last exchange becomes a fold, its lines go into it.
    const around = same ? null : at?.parentNode.closest('[data-key]'), folded = around && keyed(around.dataset.key, fresh);
    const d = same?.matches('details') ? same : same ? $('details', same) : folded && $(':scope > details:only-child', folded);
    if (!d) return;
    d.setAttribute('open', '');
    const list = d.dataset.fold && $('ol.talk', opened);
    if (list) { $('.older-fold', d)?.replaceWith(list); if (opened.dataset.loaded) d.dataset.loaded = opened.dataset.loaded; }
  });
}
// Whoever presses a place on the side still points at it on the next page, so it is open there from the beginning.
const side = $('.side');
if (side && sessionStorage.side) {
  side.classList.add('open');
  addEventListener('pointermove', () => side.classList.remove('open'), { once: true });
}
addEventListener('pagehide', () => { if (side?.matches(':hover') && matchMedia('(hover: hover)').matches) sessionStorage.side = 1; else delete sessionStorage.side; });
// They move when Kiwi comes or goes (see style.css), as a picture, and nobody can press a picture: so only then.
const icons = $('.side > div'), height = () => String(icons?.getBoundingClientRect().top);
addEventListener('pagereveal', ({ viewTransition: flight }) => {
  if (!icons || !flight || sessionStorage.icons !== height()) return;
  icons.style.viewTransitionName = 'none';
  flight.finished.finally(() => { icons.style.viewTransitionName = ''; });
});
addEventListener('pagehide', () => { sessionStorage.icons = height(); });
// How long ago something was: it goes on by itself, and is right wherever on earth it is read.
const words = new Intl.RelativeTimeFormat('en', { numeric: 'auto' }), SPANS = [['day', 86400], ['hour', 3600], ['minute', 60]];
const SHORT = { day: (n) => (n === 1 ? 'Yesterday' : `${n} days`), hour: (n) => `${n} h`, minute: (n) => `${n} min` };
const ago = (el = document) => $$('time[data-at]', el).forEach((t) => {
  const at = +t.dataset.at, s = (Date.now() - at) / 1000, [unit, size] = SPANS.find(([, size]) => s >= size) ?? [];
  const n = Math.floor(s / size);
  t.textContent = t.className ? (unit ? SHORT[unit](n) : 'now') : unit ? words.format(-n, unit) : 'just now';
  t.title = new Date(at).toLocaleString('en', { dateStyle: 'medium', timeStyle: 'short' });
});
live(ago); setInterval(() => ago(), 3e4);
// Where somebody came from is known by its name, and the way back leads there, to the same spot. Whoever came from
// elsewhere, or whose browser doesn't say, gets to the page above, as it stands in the HTML.
const up = $('.up');
if (up || $('.places, .side')) sessionStorage[location.pathname] = document.title.replace(/ · [^·]*$/, '');
const before = up && document.referrer.startsWith(`${location.origin}/`) && window.navigation?.entries().slice(0, navigation.currentEntry?.index ?? 0).findLast(({ url }) => url && new URL(url).pathname !== location.pathname);
const where = before && sessionStorage[new URL(before.url).pathname];
if (where) {
  up.href = before.url; up.ariaLabel = `Back to ${where}`; $('span', up).textContent = where;
  up.addEventListener('click', (e) => { if (!e.metaKey && !e.ctrlKey && !e.shiftKey) { e.preventDefault(); navigation.traverseTo(before.key); } });
}
let stream, again, away = 0;
function connect() {
  stream?.close(); clearTimeout(again);
  const u = document.body.dataset.live;
  if (document.hidden || !u) return;
  stream = new EventSource(`${u}${u.includes('?') ? '&' : '?'}v=${$$('.part').map((p) => `${p.id}:${p.dataset.v}`)}`);
  stream.onmessage = (e) => Object.entries(JSON.parse(e.data)).forEach(([name, html]) => swap(name, html));
  // Always reconnect through connect() so v= carries current versions, never the stale initial ones.
  // A local hub restart (readyState 0) retries in 3s; a refused stream (readyState 2) retries in 1s if it
  // was open (used-up ticket) or 60s if never open (sleeping hub — don't wake it).
  let was = false;
  stream.onopen = () => { was = true; };
  stream.onerror = () => {
    const closed = stream.readyState === 2;
    stream.close();
    again = setTimeout(connect, closed ? (was ? 1e3 : 6e4) : 3e3);
  };
}
// A hub that has slept may have another address, and only a new page knows it. What somebody writes here comes first.
document.addEventListener('securitypolicyviolation', (e) => {
  if (e.effectiveDirective !== 'connect-src' || isWriting() || Date.now() - (sessionStorage.moved ?? 0) < 6e4) return;
  sessionStorage.moved = Date.now();
  location.reload();
});
// Nobody looks: nothing has to come. After a while it is another visit, with other news.
document.addEventListener('visibilitychange', () => {
  if (document.hidden) { away = Date.now(); clearTimeout(again); return stream?.close(); }
  if (Date.now() - away > 18e5) location.reload(); else connect();
});
addEventListener('pageshow', connect);
addEventListener('pagehide', () => { clearTimeout(again); stream?.close(); });

// The hub begins again. Until then there is no page, or still the old one.
async function back(form) {
  stream?.close();
  form.parentElement.innerHTML = '<p role="status">It’s coming back. This takes a few seconds.</p>';
  for (let tries = 0, page = ''; tries < 40 && (!page || page.includes('/back"')); tries++) {
    await new Promise((done) => setTimeout(done, 1000));
    page = await fetch(location.href, { headers: { accept: 'text/html' } }).then((answer) => answer.text(), () => '');
  }
  location.reload();
}

// --- Doing something ---
// What an error says is for agents too, and can have anything in it. If it leads to a page, there is a link.
const WAYS = { '/account': 'Your account', '/in': 'Sign in' };
function say(place, { message, next = [] }) {
  place.textContent = message;
  const steps = next.join(' ').split(/\s+/).map((word) => word.replace(location.origin, '').replace(/[.,]$/, ''));
  const to = Object.keys(WAYS).find((way) => steps.includes(way));
  if (to) place.append(' ', make(`<a href="${to}">${WAYS[to]}</a>`));
}
document.addEventListener('submit', async (e) => {
  const form = e.target;
  if (form.method === 'get') return;
  e.preventDefault();
  if (form.isUnderWay) return;   // once is enough
  form.isUnderWay = true;
  $('.trouble', form)?.remove();
  const sent = new FormData(form);
  const body = new URLSearchParams(sent).toString();
  const answer = await (async () => fetch(form.action, { method: 'POST', body, headers: {
    'content-type': 'application/x-www-form-urlencoded',
    ...(localStorage.knujia && { authorization: `Bearer ${localStorage.knujia}` }),
    // On a hub for others some things need the person's finger: see door.js.
    ...('touch' in form.dataset && !localStorage.knujia && await touch(form.action, body)),
  } }))().catch((e) => e);
  form.isUnderWay = false;
  // It is off the hub, or there again, or nothing of it is left: its address says which.
  if (answer.ok && /\/(off|on|delete)$/.test(form.action)) return location.assign(form.action.replace(/\/\w+$/, ''));
  if (answer.ok) return /\/(leave|new)$/.test(form.action) ? location.assign(await answer.text()) : form.action.endsWith('/back') ? back(form) : form.action.endsWith('/public') ? location.assign(location.pathname) : form.action.endsWith('/rules') ? location.replace(form.action) : /\/(private|looked|away|forget|github|yes|no|key)$/.test(form.action) ? location.reload() : form.dispatchEvent(new CustomEvent('done', { detail: sent }));
  // Something has landed since they have read what they show to everybody.
  if (answer.status === 409 && form.action.endsWith('/public')) return location.assign(`?past=${sent.get('past')}&seen=${sent.get('seen')}`);
  const trouble = make('<p class="trouble" role="alert">That didn’t arrive. Try it again.</p>');
  if (answer.name === 'NotAllowedError') trouble.innerHTML = 'This needs a touch with a passkey of yours. <a href="/account">Make one</a> if you have none yet.';
  if (answer.told) say(trouble, answer);
  if (answer.status === 401) trouble.innerHTML = '<a href="/in">Sign in</a> again, then try it.';
  else if (answer.status < 500) await answer.json().then((said) => say(trouble, said), () => {});
  form.prepend(trouble);
});

// The door opens by itself with the last digit.
$('.digits')?.addEventListener('input', ({ target }) => { if (target.value.length === target.maxLength) target.form.requestSubmit(); });
