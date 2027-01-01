// What somebody points at opens on top of the chat. Without this it is a page. A press beside it closes it, and so does
// the way back, which is all that a phone has: so there is one more step back for as long as it is open.
{
  const over = document.body.appendChild(document.createElement('dialog'));
  const cross = make('<button type="button" class="cross" aria-label="Close">×</button>');
  const isBeside = ({ clientX: x, clientY: y }) => { const at = over.getBoundingClientRect(); return x < at.left || x > at.right || y < at.top || y > at.bottom; };
  cross.addEventListener('click', () => over.close());
  addEventListener('popstate', () => over.open && over.close());
  if (history.state?.isOver) history.replaceState(null, '');
  document.addEventListener('click', async (e) => {
    if (e.target === over && isBeside(e)) return over.close();
    const a = e.target.closest('a.place');
    if (!a || e.metaKey || e.ctrlKey || e.shiftKey) return;
    e.preventDefault();
    const page = await fetch(a.href, { headers: { accept: 'text/html' } }).then((answer) => answer.ok ? answer.text() : '', () => '');
    const place = new DOMParser().parseFromString(page, 'text/html').getElementById('place');
    if (!place) return void (location.href = a.href);
    over.replaceChildren(cross, place);
    over.ariaLabel = $('h1', place)?.textContent ?? a.textContent;
    // The cross gets the focus, seen or not, or whoever has only keys would be caught in the frame of a page.
    if (!over.open) { history.pushState({ isOver: true }, ''); over.showModal(); }
    over.scrollTop = 0;
  });
  over.addEventListener('close', () => {
    if (over.open) return;
    over.replaceChildren();   // a clip stops
    if (history.state?.isOver) history.back();
  });
}

// Writing in the chat, or below what it is about: @ offers names, Enter sends, and whoever reads the newest stays with the newest.
if ($('.shell')) {
  const form = $('.shell'), text = $('textarea', form), pick = $('#pick'), to = $('.to', form);
  const about = form.elements.to.value;
  const answer = (id = '', who = '') => { form.elements.to.value = id || about; to.hidden = !id; $('b', to).textContent = who; if (id) text.focus(); };

  // The chat ends with the newest, and begins there, unless somebody was sent to one message.
  let atEnd = !about && !/\/M\d+$/i.test(location.pathname);
  const last = () => atEnd && scrollTo({ top: document.documentElement.scrollHeight });
  const sent = document.getElementById(location.pathname.split('/').pop());
  if (sent) { sent.closest('details')?.setAttribute('open', ''); sent.scrollIntoView({ block: 'center' }); sent.classList.add('fresh'); }
  const look = () => { atEnd = innerHeight + scrollY > document.documentElement.scrollHeight - 120; };
  addEventListener('scroll', look, { passive: true });
  document.addEventListener('load', last, true);   // a picture comes later than its message
  const fold = async (d, isByHand) => {
    const u = d.dataset.fold, key = `${u}#${d.dataset.fv ?? ''}`;
    if (!u || d.dataset.loaded === key) return;
    const prev = d.dataset.loaded;
    d.dataset.loaded = key;
    const h = await fetch(u, { headers: { accept: 'text/html' } }).then((r) => (r.ok ? r.text() : ''), () => ''), l = h && $('ol.talk', make(`<div>${h}</div>`));
    if (!l) return prev ? (d.dataset.loaded = prev) : delete d.dataset.loaded;
    if (!d.isConnected || d.dataset.loaded !== key) return;
    if (isByHand) atEnd = false;   // they read it from its beginning
    put($('.older-fold, ol.talk', d), l);
    look();
  };
  document.addEventListener('toggle', ({ target: d }) => { if (atEnd) look(); if (d.open && d.dataset.fold) fold(d, true); }, true);
  live((p) => { last(); if (p.id === 'names') offer(); $$('details[open][data-fold]', p).forEach((d) => fold(d)); });

  // --- Names ---
  const word = () => /(?:^|[\s(])@([\w.-]*)$/.exec(text.value.slice(0, text.selectionStart));
  function offer() {
    const asked = document.activeElement === text && word(), like = asked && asked[1].toLowerCase();
    const found = asked ? $$('#everybody li').filter((li) => li.dataset.name.toLowerCase().split(/(?=[-_.])/).some((_, i, all) => all.slice(i).join('').replace(/^[-_.]/, '').startsWith(like))).slice(0, 6) : [];
    pick.replaceChildren(...found.map((li, i) => { const it = li.cloneNode(true); it.id = `pick-${i}`; return it; }));
    pick.hidden = !found.length; text.setAttribute('aria-expanded', !pick.hidden);
    choose(0);
  }
  const chosen = () => $('[aria-selected=true]', pick);
  function choose(i) {
    const all = [...pick.children], it = all.at(i % all.length);
    all.forEach((li) => li.setAttribute('aria-selected', li === it));
    if (it) text.setAttribute('aria-activedescendant', it.id); else text.removeAttribute('aria-activedescendant');
  }
  function take(li) {
    const end = text.selectionStart, start = end - word()[1].length;
    text.setRangeText(`${li.dataset.name} `, start, end, 'end');
    pick.hidden = true; text.setAttribute('aria-expanded', false); text.focus();
  }
  text.addEventListener('input', offer);
  text.addEventListener('blur', () => { pick.hidden = true; });
  pick.addEventListener('pointerdown', (e) => { e.preventDefault(); const li = e.target.closest('li'); if (li) take(li); });
  text.addEventListener('keydown', (e) => {
    if (e.isComposing) return;
    if (!pick.hidden) {
      const i = [...pick.children].indexOf(chosen());
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); return choose(i + (e.key === 'ArrowDown' ? 1 : -1)); }
      if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); return take(chosen()); }
      if (e.key === 'Escape') { pick.hidden = true; return; }
    }
    if (e.key === 'Escape') answer();
    // On a phone Enter is a new line, because there is a button right beside it.
    if (e.key === 'Enter' && !e.shiftKey && matchMedia('(hover: hover)').matches) { e.preventDefault(); if (text.value.trim() && !e.repeat) form.requestSubmit(); }
  });

  // --- Answers ---
  document.addEventListener('click', ({ target }) => { const b = target.closest('.reply'); if (b) answer(b.dataset.to, b.dataset.who); });
  $('button', to).addEventListener('click', () => { answer(); text.focus(); });
  // Whoever goes on writing meanwhile keeps that.
  form.addEventListener('done', ({ detail }) => { const sent = detail.get('text'); if (text.value.startsWith(sent)) text.value = text.value.slice(sent.length).trimStart(); if (form.elements.to.value === detail.get('to')) answer(); text.focus(); atEnd = true; const { pathname } = location, all = pathname.replace(/(\/chat)?\/M\d+$/i, '/chat'); if (all !== pathname) location.href = all; });
}
