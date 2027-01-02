// Light or dark, before anything is drawn, so that nothing flashes. Until somebody chooses, it is like the rest of their computer.
{
  const computer = matchMedia('(prefers-color-scheme: dark)'), root = document.documentElement;
  const show = () => {
    const { mode } = localStorage;
    root.dataset.mode = mode ?? (computer.matches ? 'dark' : 'light');
    document.querySelectorAll('[data-to]').forEach((button) => button.setAttribute('aria-pressed', button.dataset.to === (mode ?? '')));
    // A README can have another picture for the dark.
    document.querySelectorAll('picture > source[media]').forEach((source) => { source.media = mode ? (mode === 'dark' ? 'all' : 'not all') : '(prefers-color-scheme: dark)'; });
  };
  show();
  computer.addEventListener('change', show);
  addEventListener('storage', show);
  document.addEventListener('DOMContentLoaded', show);
  document.addEventListener('click', ({ target }) => {
    const button = target.closest('.mode, [data-to]');
    if (!button) return;
    // On the side is the other one. If that is how the computer is anyway, it goes on with the computer.
    const other = root.dataset.mode === 'dark' ? 'light' : 'dark', to = button.dataset.to ?? (computer.matches === (other === 'dark') ? '' : other);
    if (to) localStorage.mode = to; else delete localStorage.mode;
    show();
  });
}
