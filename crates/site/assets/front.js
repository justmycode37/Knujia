// Their eyes follow whoever is there.
{
  const eyes = $$('.eyes');
  const look = (e) => eyes.forEach((pair) => {
    const box = pair.ownerSVGElement.getBoundingClientRect(), x = e.clientX - box.left - box.width / 2, y = e.clientY - box.top - box.height / 2;
    const far = Math.hypot(x, y) || 1, much = Math.min(1, far / 160) / far;
    pair.style.transform = `translate(${(x * much * 1.7).toFixed(2)}px,${(y * much * 1.3).toFixed(2)}px)`;
  });
  addEventListener('pointermove', look, { passive: true });
  addEventListener('pointerdown', look, { passive: true });
  document.documentElement.addEventListener('pointerleave', () => eyes.forEach((pair) => { pair.style.transform = ''; }));
}
