// Which change a square of Today is: who, what, when and how many lines. It stands below all of them, where no finger covers
// it, and stays while one is between two squares. With a finger the first touch shows it, and the second one opens it.
{
  let on;   // where the chosen one leads
  const all = () => $$('.pace a');
  const show = (a) => {
    const told = $('.told'), was = $('.pace .on');
    if (!told || (a && a === was && told.children[1])) return;
    was?.classList.remove('on'); told.children[1]?.remove();
    on = a?.href; told.firstElementChild.hidden = !!a;
    if (!a) return;
    a.classList.add('on');
    const [who, what] = a.ariaLabel.split(/: (.*)/s), [added, removed] = a.dataset.lines.split(' ').map(Number);
    const it = make('<a tabindex="-1"><b></b><small id="told"><span></span> · <time></time><span class="lines"></span></small></a>');
    it.href = a.href; $('b', it).textContent = a.dataset.more ? `${what} and ${a.dataset.more} more` : what; $('span', it).textContent = who;
    $('time', it).dataset.at = a.dataset.at; ago(it);
    for (const [kind, n] of [['added', added && `+${added.toLocaleString('en')}`], ['removed', removed && `−${removed.toLocaleString('en')}`]]) {
      if (n) $('.lines', it).append($('.lines', it).firstChild ? ' ' : ' · ', Object.assign(document.createElement('span'), { className: kind, textContent: n }));
    }
    told.append(it);
  };
  /** One stop for the key that goes on, and the arrows for what is in it. It begins with the newest. */
  const stop = (a) => all().forEach((one) => { one.tabIndex = one === a ? 0 : -1; });
  const near = ({ clientX: x, clientY: y }) => {
    const far = (a) => { const r = a.getBoundingClientRect(); return Math.hypot(r.x + r.width / 2 - x, r.y + r.height / 2 - y); };
    return all().map((a) => [far(a), a]).sort(([a], [b]) => a - b)[0]?.[1];
  };
  const held = () => (document.activeElement?.matches('.pace a:focus-visible') ? document.activeElement : undefined);
  const leave = (e) => { if (e.pointerType !== 'touch' && !e.relatedTarget?.closest?.('.pace, .told')) show(held()); };
  live((part) => {
    const pace = $('.pace', part);
    if (!pace) return;
    const a = on && all().find((one) => one.href === on);
    stop(a || all().at(-1)); show(a);
    pace.addEventListener('pointerover', (e) => { const over = e.pointerType !== 'touch' && e.target.closest('a'); if (over) show(over); });
    pace.addEventListener('pointerleave', leave);
    $('.told', part).addEventListener('pointerleave', leave);
    pace.addEventListener('click', (e) => {
      if (e.pointerType !== 'touch') return;
      e.preventDefault();
      const a = near(e);
      if (a.href === on) location.assign(a.href); else show(a);
    });
    pace.addEventListener('focusin', ({ target }) => { if (!target.matches(':focus-visible')) return; stop(target); target.setAttribute('aria-describedby', 'told'); show(target); });
    pace.addEventListener('focusout', () => show());
    pace.addEventListener('keydown', (e) => {
      const squares = all(), at = squares.indexOf(e.target), pile = $$('a', e.target.parentNode), wide = pile.filter((a) => a.offsetTop === pile[0].offsetTop).length, n = pile.indexOf(e.target);
      const to = { ArrowLeft: squares[at - 1], ArrowRight: squares[at + 1], ArrowUp: pile[n + wide], ArrowDown: pile[n - wide], Home: squares[0], End: squares.at(-1) };
      if (!(e.key in to) || e.metaKey || e.ctrlKey || e.altKey) return;
      e.preventDefault(); to[e.key]?.focus();
    });
  });
  document.addEventListener('pointerdown', ({ target }) => { if (on && !target.closest?.('.pace, .told')) show(); });
}
