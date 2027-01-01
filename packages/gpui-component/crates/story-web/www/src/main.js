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

function hostPrefersDark() {
  if (!embedded) return undefined;
  try {
    return window.parent.document.documentElement.classList.contains('dark');
  } catch {

    return window.matchMedia('(prefers-color-scheme: dark)').matches;
  }
}

function watchHostTheme(wasm) {
  if (!embedded) return;
  let root;
  try {
    root = window.parent.document.documentElement;
  } catch {
    return;
  }

  let current = root.classList.contains('dark');
  new MutationObserver(() => {
    const next = root.classList.contains('dark');
    if (next !== current) {
      current = next;
      document.documentElement.classList.toggle('dark', next);
      wasm.set_theme(next);
    }
  }).observe(root, { attributes: true, attributeFilter: ['class'] });
}

async function init() {
  const loadingEl = document.getElementById('loading');

  watchPlatformInput();

  try {

    const wasm = await import('./wasm/gpui_component_story_web.js');
    await wasm.default();

    const story = new URLSearchParams(window.location.search).get('story');
    await wasm.run(story || undefined, hostPrefersDark());
    watchHostTheme(wasm);

    loadingEl?.remove();
  } catch (error) {
    console.error('Failed to initialize:', error);

    if (loadingEl) {
      loadingEl.innerHTML = `
        <div class="error">
          <h2>Failed to load the application</h2>
          <p>${error.message || error}</p>
          <p style="margin-top: 10px; font-size: 14px;">
            Please check the console for more details.
          </p>
        </div>
      `;
    }
  }
}

init();
