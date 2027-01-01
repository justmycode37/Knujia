// A chart is one stop for the keyboard: the arrows go from column to column, and up and down between people.
document.addEventListener('keydown', (e) => {
  const at = e.target.closest?.('.bars a'), step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: 1, ArrowDown: -1 }[e.key];
  if (!at || !step || e.metaKey || e.ctrlKey || e.altKey) return;
  const column = at.closest('.bars > div > *'), isUp = e.key === 'ArrowUp' || e.key === 'ArrowDown';
  const links = (el) => (el.matches('a') ? [el] : $$('a', el));
  let to = column, next;
  if (isUp) next = links(column)[links(column).indexOf(at) + step];
  else do { to = step < 0 ? to.previousElementSibling : to.nextElementSibling; next = to && links(to)[0]; } while (to && !next);
  e.preventDefault();
  if (!next) return;
  [at.tabIndex, next.tabIndex] = [-1, 0];
  next.focus();
});
