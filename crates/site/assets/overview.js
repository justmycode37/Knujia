// Home and its greeting, by the clock of whoever looks. "More" puts more of the same page into it.
const daytime = $('.daytime'), greet = () => {
  const hour = new Date().getHours();
  if (daytime) daytime.textContent = hour >= 5 && hour < 12 ? 'morning' : hour >= 12 && hour < 18 ? 'afternoon' : 'evening';
};
greet(); setInterval(greet, 6e4);

/** What is another one on that page comes into this one, which goes on as that one from there. */
async function renew(to) {
  const answer = await fetch(to, { headers: { accept: 'text/html' } }).catch(() => ({}));
  if (!answer.ok) return location.assign(to);
  const page = new DOMParser().parseFromString(await answer.text(), 'text/html');
  $$('.part', page).forEach((part) => swap(part.id, part.outerHTML));
  history.replaceState(null, '', to.replace(/#.*/, ''));
  if (page.body.dataset.live) { document.body.dataset.live = page.body.dataset.live; connect(); }
}
document.addEventListener('click', async (e) => {
  const more = e.target.closest?.('a.more');
  if (!more || e.metaKey || e.ctrlKey || e.shiftKey) return;
  e.preventDefault();
  await renew(more.getAttribute('href'));
  // Whoever came by keyboard goes on at the first one that is new.
  if (document.activeElement === document.body) $('a', document.getElementById(more.hash.slice(1)) ?? make('<p></p>'))?.focus({ preventScroll: true });
});

// Which hour a pile is, by the clock of whoever looks, in the place of how many changes there were.
addEventListener('pointerover', ({ target }) => {
  const sum = $('.sum > span'), pile = target.closest?.('.hours > span');
  if (!sum) return;
  sum.dataset.all ??= sum.textContent;
  sum.parentNode.lastElementChild.hidden = !!pile;
  sum.textContent = pile ? `${pile.dataset.says.replace(/^0/, 'No')} at ${new Date(+pile.dataset.at).getHours()}:00` : sum.dataset.all;
});

// All of it is read, or one of them was on another page: here it is no news any more, and on the bell neither.
if ($('#notifications')) {
  const again = () => renew(location.pathname + location.search);
  document.addEventListener('done', again, true);
  addEventListener('pageshow', (e) => { if (e.persisted) again(); });
}
