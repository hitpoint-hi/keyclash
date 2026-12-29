(() => {
  const layoutAnswer = document.getElementById('keyboard-layouts');
  if (layoutAnswer) {
    const showAnswer = () => { layoutAnswer.open = true; };
    const checkHash = () => {
      if (location.hash === '#keyboard-layouts') showAnswer();
    };
    document.querySelector('a[href="#keyboard-layouts"]')?.addEventListener('click', showAnswer);
    window.addEventListener('hashchange', checkHash);
    checkHash();
  }

  function fallbackCopy(text) {
    const area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.opacity = '0';
    document.body.appendChild(area);
    area.select();
    let ok = false;
    try {
      ok = document.execCommand('copy');
    } catch {
      ok = false;
    }
    area.remove();
    return ok;
  }

  async function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch {
        return fallbackCopy(text);
      }
    }
    return fallbackCopy(text);
  }

  document.addEventListener('click', async (event) => {
    const button = event.target.closest('[data-copy-text]');
    if (!button) return;
    const text = button.dataset.copyText;
    if (!text) return;
    const ok = await copyText(text);
    const original = button.dataset.copyLabel || button.textContent.trim();
    button.dataset.copyLabel = original;
    button.textContent = ok ? 'Copied' : 'Copy failed';
    button.dataset.copied = ok ? 'true' : 'false';
    clearTimeout(button._copyTimer);
    button._copyTimer = setTimeout(() => {
      button.textContent = original;
      delete button.dataset.copied;
    }, 1800);
  });
})();
