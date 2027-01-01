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
  live((p) => { last(); if (p.id === 'names') { offer(); draw(); } $$('details[open][data-fold]', p).forEach((d) => fold(d)); });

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
    const end = text.selectionStart;
    write(end - word()[1].length - 1, end, `@${li.dataset.name}${ROOM} `);
    pick.hidden = true; text.setAttribute('aria-expanded', false); text.focus();
  }

  // --- Tags ---
  // The field stays one of plain words, or undo, accents and the keyboard of a phone would break. A tag in it is "@Fig" and four
  // spaces that don't break, the room for its character, and how it looks is drawn on top. What is sent has none of them.
  const ROOM = '\u00a0'.repeat(4), TAG = new RegExp(`@([\\w.-]+)${ROOM}`, 'g');
  const NEXT_TO = new RegExp(`([\\p{L}\\p{N}@/._-]?)${TAG.source}(?=([\\w/(@-]|\\.\\w)?)`, 'gu');
  const tags = $('.tags', form);
  const plain = (s) => s.replace(NEXT_TO, (_, before, name, after) => `${before}${before && ' '}@${name}${after ? ' ' : ''}`);
  const tagged = (s, before = '') => s.replace(/(?<=^|[\s(])@([\w.-]*\w)(?![\w/(@-]|\u00a0{4})/g, (word, name, at) => {
    const li = (before + s.slice(0, at)).split('`').length % 2 && whose(name);   // in code nobody is addressed
    return li ? `@${li.dataset.name}${ROOM}` : word;
  });
  /** A part of a name is enough if it can only be one, as the hub has it: "@mirror" is opus-mirror. */
  function whose(name) {
    const like = name.toLowerCase(), all = $$('#everybody li').map((li) => [li.dataset.name.toLowerCase(), li]);
    const those = all.filter(([name]) => name.split(/[-_.]/).includes(like));
    return (all.find(([name]) => name === like) ?? (those.length === 1 ? those[0] : []))[1];
  }
  /** As if somebody had typed it, so it can be undone. */
  const write = (from, to, s) => { text.setSelectionRange(from, to); document.execCommand(s ? 'insertText' : 'delete', false, s); };
  const places = () => [...text.value.matchAll(TAG)].filter((m) => whose(m[1])).map((m) => [m.index, m.index + m[0].length, whose(m[1])]);
  function draw() {
    let end = 0;
    const drawn = places().flatMap(([from, to, li]) => {
      const tag = make('<span><span class="at"></span></span>'), before = text.value.slice(end, from);
      tag.prepend(text.value.slice(from, to)); tag.lastChild.append(li.firstElementChild.cloneNode(true), li.dataset.name);
      end = to;
      return [before, tag];
    });
    tags.replaceChildren(...drawn, drawn.length ? `${text.value.slice(end)}\n\n` : '');
    tags.style.width = `${text.clientWidth}px`;   // without its scrollbar
    follow(); settle();
  }
  const follow = () => { tags.scrollTop = text.scrollTop; };
  const mark = () => {
    const all = places(), { selectionStart: from, selectionEnd: to } = text;
    $$('.at', tags).forEach((at, i) => { at.classList.toggle('chosen', from <= all[i]?.[0] && to >= all[i][1]); at.classList.toggle('next', from === to && from === all[i]?.[0]); });
  };
  text.addEventListener('scroll', follow, { passive: true });
  new ResizeObserver(draw).observe(text);
  addEventListener('pageshow', draw);   // what somebody had begun to write is there again
  function typed() {
    const end = text.selectionStart, before = text.value.slice(0, end), said = /(?:^|[\s(])(@[\w.-]+[,;:!?)]*[ \n])$/.exec(before)?.[1];
    const s = said && tagged(said, before.slice(0, -said.length));
    if (s !== said) write(end - said.length, end, s);
    offer(); draw();
  }
  // Whoever takes a tag back has the words again, until they type the next space.
  text.addEventListener('input', (e) => { if (!e.isComposing && e.inputType?.startsWith('insert')) typed(); else { offer(); draw(); }
    // A tag that comes back is chosen, and the next letter would take its place.
    if (e.inputType === 'historyUndo' && places().some(([from, to]) => from === text.selectionStart && to === text.selectionEnd)) text.setSelectionRange(text.selectionEnd, text.selectionEnd);
  });
  text.addEventListener('compositionend', typed);
  // One press takes a tag away, and nobody gets into the middle of one.
  text.addEventListener('beforeinput', (e) => {
    if (!e.isComposing) settle();
    const way = /^delete(?:Content|Word)(Back|For)ward$/.exec(e.inputType)?.[1], at = text.selectionStart;
    const tag = way && !e.isComposing && at === text.selectionEnd && places().find((tag) => tag[way === 'Back' ? 1 : 0] === at);
    if (tag) { e.preventDefault(); write(tag[0], tag[1]); }
  });
  let was = [0, 0];
  const settle = () => {
    const all = places(), now = [text.selectionStart, text.selectionEnd];
    const out = (p, i) => {
      const [from, to] = all.find(([from, to]) => from < p && p < to) ?? [p, p];
      return was[i] === from ? to : was[i] === to ? from : p - from < to - p ? from : to;
    };
    const next = now[0] === now[1] ? Array(2).fill(out(now[0], 0)) : now.map(out);
    if (String(next) !== String(now)) text.setSelectionRange(...next, text.selectionDirection);
    was = next;
    mark();
  };
  document.addEventListener('selectionchange', () => { if (document.activeElement === text) settle(); });
  const copy = (e) => {
    const s = plain(text.value.slice(text.selectionStart, text.selectionEnd));
    if (!s) return;
    e.preventDefault(); e.clipboardData.setData('text/plain', s);
    if (e.type === 'cut') document.execCommand('delete');
  };
  text.addEventListener('copy', copy);
  text.addEventListener('cut', copy);
  text.addEventListener('paste', (e) => {
    const s = e.clipboardData.getData('text/plain');
    if (s) { e.preventDefault(); document.execCommand('insertText', false, tagged(s, text.value.slice(0, text.selectionStart))); }
  });
  form.addEventListener('formdata', ({ formData }) => formData.set('text', plain(text.value)));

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
  form.addEventListener('done', ({ detail }) => { const sent = detail.get('text'), now = plain(text.value); if (now.startsWith(sent)) { text.value = tagged(now.slice(sent.length).trimStart()); draw(); } if (form.elements.to.value === detail.get('to')) answer(); text.focus(); atEnd = true; const { pathname } = location, all = pathname.replace(/(\/chat)?\/M\d+$/i, '/chat'); if (all !== pathname) location.href = all; });
}
