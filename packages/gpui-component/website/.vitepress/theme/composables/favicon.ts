import { watchEffect } from "vue";
import { inBrowser, useData, withBase } from "vitepress";

export function useThemeFavicon() {
  const { isDark } = useData();

  if (!inBrowser) return;

  watchEffect(() => {
    const link = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
    if (!link) return;

    link.href = withBase(isDark.value ? "/logo-dark.svg" : "/logo.svg");
  });
}
