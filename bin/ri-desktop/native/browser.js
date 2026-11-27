(command => {
  const limit = 512 * 1024;
  const bounded = value => {
    const encoded = JSON.stringify(value);
    if (encoded.length > limit) throw new Error('Page result exceeds 512 KiB; use a narrower selector');
    return encoded;
  };
  if (command.action === 'eval') {
    const result = (0, eval)(command.js);
    if (result && typeof result.then === 'function') throw new Error('Async eval is not supported; poll with a separate eval call');
    return bounded({text: typeof result === 'string' ? result : JSON.stringify(result) ?? 'undefined'});
  }
  const el = command.selector ? document.querySelector(command.selector) : document.body;
  if (!el) throw new Error('No element matches selector');
  if (command.action === 'extract') return bounded({text: el.innerText ?? el.textContent ?? '', outer_html: el.outerHTML});
  if (!command.selector) throw new Error('selector is required');
  if (el.disabled || el.getClientRects().length === 0) throw new Error('Element is disabled or hidden');
  el.scrollIntoView({block: 'center', inline: 'nearest'});
  if (command.action === 'click') { el.click(); return bounded({ok: true}); }
  if (command.action === 'fill') {
    el.focus();
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement) {
      const proto = el instanceof HTMLInputElement ? HTMLInputElement.prototype : el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLSelectElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, command.value);
    } else if (el.isContentEditable) el.textContent = command.value;
    else throw new Error('Element is not an input, select, textarea or contenteditable');
    el.dispatchEvent(new Event('input', {bubbles: true}));
    el.dispatchEvent(new Event('change', {bubbles: true}));
    return bounded({ok: true});
  }
  throw new Error('Unknown browser action');
})
