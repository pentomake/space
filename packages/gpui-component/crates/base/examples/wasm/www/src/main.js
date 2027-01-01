const embedded = window.parent !== window;

const touchOnly =
  window.matchMedia?.('(hover: none) and (pointer: coarse)').matches ?? false;

function keepKeyboardClosed(node) {
  if (node.tagName !== 'INPUT') return;

  if (touchOnly) {
    node.readOnly = true;
    node.setAttribute('inputmode', 'none');
  }

  if ((touchOnly || embedded) && document.activeElement === node) {
    node.blur();
  }
}

function watchPlatformInput() {
  document.querySelectorAll('body > input').forEach(keepKeyboardClosed);
  new MutationObserver((records) => {
    for (const record of records) {
      record.addedNodes.forEach(keepKeyboardClosed);
    }
  }).observe(document.body, { childList: true });
}

async function init() {
  const loading = document.getElementById('loading');

  watchPlatformInput();

  try {
    const wasm = await import('./wasm/gpui_base_examples_wasm.js');
    await wasm.default();
    const component = new URLSearchParams(window.location.search).get('component');
    await wasm.run(component || undefined);
    loading?.remove();
  } catch (error) {
    console.error('Failed to initialize gpui-base example:', error);
    if (loading) loading.textContent = `Failed to load example: ${error?.message || error}`;
  }
}
init();
