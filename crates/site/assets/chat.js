// Writing in the chat, or below what it is about: @ offers names, Enter sends, and whoever reads the newest stays with the newest.
{
  const form = $('.shell'), text = $('textarea', form), pick = $('#pick'), to = $('.to', form);
  const about = form.elements.to.value;
  const answer = (id = '', who = '') => { form.elements.to.value = id || about; to.hidden = !id; $('b', to).textContent = who; if (id) text.focus(); };

  // The chat ends with the newest, and begins there, unless somebody was sent to one message.
  let atEnd = !about && !/\/M\d+$/i.test(location.pathname);
  const last = () => atEnd && scrollTo({ top: document.documentElement.scrollHeight });
  const sent = document.getElementById(location.pathname.split('/').pop());
  if (sent) { sent.closest('details')?.setAttribute('open', ''); sent.scrollIntoView({ block: 'center' }); sent.classList.add('fresh'); }
  addEventListener('scroll', () => { atEnd = innerHeight + scrollY > document.documentElement.scrollHeight - 120; }, { passive: true });
  live((part) => { last(); if (part.id === 'names') offer(); });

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
