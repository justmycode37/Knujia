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
remember(document);
function swap(name, html) {
  const old = document.getElementById(name), fresh = make(html);
  if (!old) return location.reload();   // the page is another one now
  if (old.dataset.v === fresh.dataset.v) return;
  const active = old.contains(document.activeElement) && document.activeElement;
  const key = active && active.closest('[data-key]')?.dataset.key;
  remember(fresh);
  old.after(fresh);
  // What somebody has opened stays open.
  $$('[data-key]:has(> * > details[open], > details[open])', old).forEach((k) => $(`[data-key="${CSS.escape(k.dataset.key)}"] details`, fresh)?.setAttribute('open', ''));
  // What stayed the same isn't touched: a scene goes on playing.
  for (const el of $$('[data-key]', fresh)) {
    const same = $(`[data-key="${CSS.escape(el.dataset.key)}"]`, old);
    if (!same) { el.classList.add('fresh'); continue; }
    if (born.get(same) !== born.get(el)) continue;
    if (el.parentNode.moveBefore) el.parentNode.moveBefore(same, el); else el.before(same);
    el.remove();
  }
  old.remove();
  if (key) $(`[data-key="${CSS.escape(key)}"] :is(a, button)`, fresh)?.focus({ preventScroll: true });
  lives.forEach((f) => f(fresh));
}
// How long ago something was: it goes on by itself, and is right wherever on earth it is read.
const words = new Intl.RelativeTimeFormat('en', { numeric: 'auto' }), SPANS = [['day', 86400], ['hour', 3600], ['minute', 60]];
const ago = (el = document) => $$('time[data-at]', el).forEach((t) => {
  const at = +t.dataset.at, s = (Date.now() - at) / 1000, [unit, size] = SPANS.find(([, size]) => s >= size) ?? [];
  t.textContent = unit ? words.format(-Math.floor(s / size), unit) : 'just now';
  t.title = new Date(at).toLocaleString('en', { dateStyle: 'medium', timeStyle: 'short' });
});
live(ago); setInterval(() => ago(), 3e4);
let stream, away = 0;
function connect() {
  stream?.close();
  if (document.hidden || !document.body.dataset.live) return;
  stream = new EventSource(document.body.dataset.live);
  stream.onmessage = (e) => Object.entries(JSON.parse(e.data)).forEach(([name, html]) => swap(name, html));
}
// Nobody looks: nothing has to come. After a while it is another visit, with other news.
document.addEventListener('visibilitychange', () => {
  if (document.hidden) { away = Date.now(); return stream?.close(); }
  if (Date.now() - away > 18e5) location.reload(); else connect();
});
addEventListener('pageshow', connect);
addEventListener('pagehide', () => stream?.close());

// The hub begins again. Until then there is no page, or still the old one.
async function back(form) {
  stream?.close();
  form.parentElement.innerHTML = '<p role="status">It’s coming back. This takes a few seconds.</p>';
  for (let tries = 0, page = ''; tries < 40 && (!page || page.includes('/back"')); tries++) {
    await new Promise((done) => setTimeout(done, 1000));
    page = await fetch(location.href).then((answer) => answer.text(), () => '');
  }
  location.reload();
}

// --- Doing something ---
document.addEventListener('submit', async (e) => {
  const form = e.target;
  if (form.method === 'get') return;
  e.preventDefault();
  if (form.isUnderWay) return;   // once is enough
  form.isUnderWay = true;
  $('.trouble', form)?.remove();
  const sent = new FormData(form);
  const answer = await fetch(form.action, { method: 'POST', body: new URLSearchParams(sent), headers: { authorization: `Bearer ${localStorage.knujia}` } }).catch(() => {});
  form.isUnderWay = false;
  if (answer?.ok) return form.action.endsWith('/back') ? back(form) : form.dispatchEvent(new CustomEvent('done', { detail: sent }));
  const trouble = make('<p class="trouble" role="alert">That didn’t arrive. Try it again.</p>');
  if (answer?.status === 401) trouble.innerHTML = '<a href="/in">Sign in</a> again, then try it.';
  if ([400, 404, 409, 413].includes(answer?.status)) trouble.textContent = await answer.text();
  form.prepend(trouble);
});

// The door opens by itself with the last digit.
$('.digits')?.addEventListener('input', ({ target }) => { if (target.value.length === target.maxLength) target.form.requestSubmit(); });
