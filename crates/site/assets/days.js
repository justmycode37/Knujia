// Which change a square of Today is: who, what, when and how many lines. It stands below all of them, where no finger covers
// it, and stays while one is between two squares. With a finger the first touch shows it, and the second one opens it.
// Team has several such charts, and a square there says itself when it was.
{
  let on, chart;   // where the chosen one leads, and which chart of the page it is in
  const charts = () => $$('.pace'), all = (pace) => $$('a', pace);
  const hide = () => {
    const was = $('.pace .on'), told = was?.closest('.pace').nextElementSibling;
    on = undefined;
    if (!was) return;
    was.classList.remove('on'); told.children[1]?.remove(); told.firstElementChild.hidden = false;
  };
  const show = (a) => {
    if (a && a === $('.pace .on')) return;
    hide();
    if (!a) return;
    const pace = a.closest('.pace'), told = pace.nextElementSibling;
    on = a.href; chart = charts().indexOf(pace); told.firstElementChild.hidden = true;
    a.classList.add('on');
    const [who, what] = a.ariaLabel.split(/: (.*)/s), [added, removed] = (a.dataset.lines ?? '').split(' ').map(Number);
    const it = make('<a tabindex="-1"><b></b><small id="told"><span></span> · <time></time><span class="lines"></span></small></a>');
    it.href = a.href; $('b', it).textContent = a.dataset.more ? `${what} and ${a.dataset.more} more` : what; $('span', it).textContent = who;
    if (a.dataset.at) { $('time', it).dataset.at = a.dataset.at; ago(it); } else $('small', it).replaceChildren($('span', it));
    for (const [kind, n] of [['added', added && `+${added.toLocaleString('en')}`], ['removed', removed && `−${removed.toLocaleString('en')}`]]) {
      if (n) $('.lines', it).append($('.lines', it).firstChild ? ' ' : ' · ', Object.assign(document.createElement('span'), { className: kind, textContent: n }));
    }
    told.append(it);
  };
  /** One stop for the key that goes on, and the arrows for what is in it. It begins with the newest. */
  const stop = (pace, a) => all(pace).forEach((one) => { one.tabIndex = one === a ? 0 : -1; });
  const near = (pace, { clientX: x, clientY: y }) => {
    const far = (a) => { const r = a.getBoundingClientRect(); return Math.hypot(r.x + r.width / 2 - x, r.y + r.height / 2 - y); };
    return all(pace).map((a) => [far(a), a]).sort(([a], [b]) => a - b)[0]?.[1];
  };
  const held = () => (document.activeElement?.matches('.pace a:focus-visible') ? document.activeElement : undefined);
  live((part) => $$('.pace', part).forEach((pace) => {
    // What stayed the same is still the old one, and knows all this.
    if (pace.isLive) return;
    pace.isLive = true;
    const told = pace.nextElementSibling;
    const a = on && charts().indexOf(pace) === chart ? all(pace).find((one) => one.href === on) : undefined;
    stop(pace, a || all(pace).at(-1)); if (a) show(a);
    const leave = (e) => { if (e.pointerType !== 'touch' && ![pace, told].some((el) => el.contains(e.relatedTarget))) show(held()); };
    pace.addEventListener('pointerover', (e) => { const over = e.pointerType !== 'touch' && e.target.closest('a'); if (over) show(over); });
    pace.addEventListener('pointerleave', leave);
    told.addEventListener('pointerleave', leave);
    pace.addEventListener('click', (e) => {
      if (e.pointerType !== 'touch') return;
      e.preventDefault();
      const a = near(pace, e);
      if (a && a.href === on && charts().indexOf(pace) === chart) location.assign(a.href); else show(a);
    });
    pace.addEventListener('focusin', ({ target }) => { if (!target.matches(':focus-visible')) return; stop(pace, target); target.setAttribute('aria-describedby', 'told'); show(target); });
    pace.addEventListener('focusout', () => show());
    pace.addEventListener('keydown', (e) => {
      const squares = all(pace), at = squares.indexOf(e.target), pile = $$('a', e.target.offsetParent), wide = pile.filter((a) => a.offsetTop === pile[0].offsetTop).length, n = pile.indexOf(e.target);
      const to = { ArrowLeft: squares[at - 1], ArrowRight: squares[at + 1], ArrowUp: pile[n + wide], ArrowDown: pile[n - wide], Home: squares[0], End: squares.at(-1) };
      if (!(e.key in to) || e.metaKey || e.ctrlKey || e.altKey) return;
      e.preventDefault(); to[e.key]?.focus();
    });
  }));
  document.addEventListener('pointerdown', ({ target }) => { if (on && !target.closest?.('.pace, .told')) show(); });
}
