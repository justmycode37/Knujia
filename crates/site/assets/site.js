// Every page can be read without this. It makes them live, and it is the only one that can do something:
// the person's token is in the storage of this site, where no other page gets at it.
const $ = (sel, el = document) => el.querySelector(sel), $$ = (sel, el = document) => [...el.querySelectorAll(sel)];
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const still = calm || new URLSearchParams(location.search).has('still');
const make = (html) => { const t = document.createElement('template'); t.innerHTML = html; return t.content.firstElementChild; };

/** What gives life to a part of the page: runs now, and again for each part that is replaced. */
const lives = [], live = (f) => { lives.push(f); f(document); };
/** By the name of a part: gets the old one, and returns what to do when the new one is there. */
const moves = {};

// --- What changed comes as HTML, and replaces its part of the page ---
const born = new WeakMap(), remember = (el) => $$('[data-key]', el).forEach((k) => born.set(k, k.outerHTML));
remember(document);
/** Somebody is in the middle of something there. */
const busy = (el) => $(':popover-open', el) || $$('input[name=text], textarea', el).some((field) => field.value || field === document.activeElement);
const later = new Map();
function swap(name, html) {
  const old = document.getElementById(name), fresh = make(html);
  if (!old) return location.reload();   // the page is another one now
  later.delete(name);
  if (old.dataset.v === fresh.dataset.v) return;
  if (busy(old)) return later.set(name, html);
  const active = old.contains(document.activeElement) && document.activeElement, after = moves[name]?.(old);
  const spot = active && active.closest('[data-key], [data-who]')?.dataset, key = spot && (spot.who ? `[data-who="${CSS.escape(spot.who)}"]` : `[data-key="${CSS.escape(spot.key)}"]`);
  remember(fresh);
  old.after(fresh);
  // What stayed the same isn't touched: a scene goes on playing.
  for (const el of $$('[data-key]', fresh)) {
    const same = $(`[data-key="${CSS.escape(el.dataset.key)}"]`, old);
    if (!same) { el.classList.add('fresh'); continue; }
    if (born.get(same) !== born.get(el)) continue;
    if (el.parentNode.moveBefore) el.parentNode.moveBefore(same, el); else el.before(same);
    el.remove();
  }
  old.remove();
  if (key) $(key, fresh)?.querySelector('a, button')?.focus({ preventScroll: true });
  lives.forEach((f) => f(fresh));
  after?.(fresh);
}
const settle_later = () => setTimeout(() => later.forEach((html, name) => swap(name, html)), 150);
['focusout', 'toggle'].forEach((type) => document.addEventListener(type, settle_later, true));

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
  if (Date.now() - away > 18e5 && !busy(document)) location.reload(); else connect();
});
addEventListener('pageshow', connect);
addEventListener('pagehide', () => stream?.close());

// The hub begins again. Until then there is no page, or still the old one.
async function back(form) {
  stream?.close();
  form.parentElement.innerHTML = '<p role="status">It’s coming back. This takes a few seconds.</p>';
  for (let tries = 0, page = ''; tries < 40 && (!page || page.includes(' data-again=""')); tries++) {
    await new Promise((done) => setTimeout(done, 1000));
    page = await fetch(location.href).then((answer) => answer.text(), () => '');
  }
  location.reload();
}

// --- Writing ---
const composer = $('.composer'), box = $('.composer textarea');
document.addEventListener('submit', async (e) => {
  const form = e.target, field = $('[name=text]:not(button)', form);
  if (field && !field.value.trim()) { e.preventDefault(); return field.focus(); }
  if (form.method === 'get') return;
  e.preventDefault();
  $('.trouble', form)?.remove();
  if (form.dataset.then) stream?.close();   // what comes of it is on another page
  const words = new URLSearchParams(new FormData(form, e.submitter)), text = field?.value.trim();
  if (e.submitter) e.submitter.disabled = true;   // once is enough
  const answer = await fetch(form.action, { method: 'POST', body: words, headers: { authorization: `Bearer ${localStorage.knujia}` } }).catch(() => {});
  if (e.submitter) e.submitter.disabled = false;
  if (answer?.ok && form.dataset.then) return location.assign(form.dataset.then);
  if (answer?.ok && 'again' in form.dataset) return back(form);
  if (!answer?.ok) {
    const trouble = make('<p class="trouble" role="alert">That didn’t arrive. Send it again.</p>');
    if (answer?.status === 401) trouble.innerHTML = 'This browser has to <a href="/in">come in</a> again.';
    // Where one only presses a button, the reason is one that a person can do something about.
    if (answer?.status === 409 && form.matches('.plain')) trouble.textContent = await answer.text();
    return form.prepend(trouble);
  }
  if (form.matches('.plain')) form.closest('[popover]')?.hidePopover();
  if (field) { field.value = ''; field.dispatchEvent(new Event('input', { bubbles: true })); }
  if (field && (form.matches('.pin') || form.closest('.with'))) {
    const said = make('<p class="bubble fresh"></p>');
    said.textContent = text; (form.matches('.pin') ? form.firstElementChild : form).before(said, make('<p class="fresh" role="status">Got it.</p>'));
    form.dispatchEvent(new Event('sent'));
  }
  if (form === composer) to_end = true;
  document.activeElement?.matches('.option') && document.activeElement.blur();
  connect();
});
let to_end = false;
moves.said = () => (fresh) => { $('article:last-child', fresh)?.classList.add('fresh'); if (to_end) scrollTo({ top: document.documentElement.scrollHeight, behavior: still ? 'auto' : 'smooth' }); to_end = false; };
document.addEventListener('keydown', (e) => {
  const typing = e.target.matches('input, textarea');
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.target.matches('textarea')) { e.preventDefault(); e.target.form.requestSubmit(); }
  if (e.key === 'Escape' && typing && !e.target.closest('[popover]')) e.target.blur();
  if (e.key === '/' && !typing && box) { e.preventDefault(); box.focus(); }
});
if (!CSS.supports('field-sizing', 'content')) document.addEventListener('input', ({ target }) => { if (target.matches('textarea')) { target.style.height = 'auto'; target.style.height = `${target.scrollHeight}px`; } });
// A sentence that somebody could say is there already
document.addEventListener('click', (e) => {
  const from = e.target.closest('[data-write]');
  if (!from) return;
  e.preventDefault(); box.value = from.dataset.write; box.focus();
});

// The door opens by itself with the last digit.
$('.digits')?.addEventListener('input', ({ target }) => { if (target.value.length === target.maxLength) target.form.requestSubmit(); });
