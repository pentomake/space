import { defineComponent, h } from "vue";
import type { Theme } from "vitepress";
import DefaultTheme from "vitepress/theme";
import "@fontsource-variable/jetbrains-mono";
import "./style.css";
import GitHubStar from "./components/GitHubStar.vue";
import LanguageSwitcher from "./components/LanguageSwitcher.vue";
import ComponentExample from "./components/ComponentExample.vue";
import SidebarFilter from "./components/SidebarFilter.vue";
import { useThemeFavicon } from "./composables/favicon";
import config from "../../../crates/ui/Cargo.toml";

const Layout = defineComponent({
  name: "Layout",
  setup() {
    useThemeFavicon();

    return () =>
      h(DefaultTheme.Layout, null, {
        "doc-before": () => h(ComponentExample),

        "nav-bar-content-after": () => [h(GitHubStar), h(LanguageSwitcher)],

        "nav-screen-content-after": () =>
          h(LanguageSwitcher, { screenMenu: true }),

        "sidebar-nav-before": () => h(SidebarFilter),
      });
  },
});

export default {
  extends: DefaultTheme,
  Layout,
  enhanceApp({ app, router, siteData }) {

    app.component("GitHubStar", GitHubStar);
    app.component("LanguageSwitcher", LanguageSwitcher);
    app.component("ComponentExample", ComponentExample);

    app.config.globalProperties.GPUI_VERSION = "0.2.2";
    app.config.globalProperties.VERSION = config.package.version;
  },
} satisfies Theme;
