(function () {
  var root = document.documentElement;
  var media = window.matchMedia("(prefers-color-scheme: dark)");
  function apply() {
    var dark = media.matches;
    root.dataset.theme = dark ? "dark" : "light";
    var meta = document.getElementById("theme-color");
    if (meta) {
      var bg = getComputedStyle(root).getPropertyValue("--bg").trim();
      meta.setAttribute("content", bg || (dark ? "#060606" : "#ffffff"));
    }
  }
  try {
    apply();
  } catch (e) {
    root.dataset.theme = "dark";
  }
  if (media.addEventListener) media.addEventListener("change", apply);
  else if (media.addListener) media.addListener(apply);

  try {
    var cookie = document.cookie
      .split("; ")
      .find(function (part) {
        return part.indexOf("space_sidebar_width=") === 0;
      });
    var raw = cookie ? cookie.split("=")[1] : localStorage.getItem("space.sidebar.width");
    var width = Number(raw);
    if (Number.isFinite(width) && width > 0) {
      root.style.setProperty(
        "--sidebar-width",
        Math.min(400, Math.max(242, Math.round(width))) + "px",
      );
    }
    if (localStorage.getItem("space.sidebar.open") === "false") {
      root.classList.add("sidebar-hidden");
    }
    root.dataset.chatActive = localStorage.getItem("space.chat.active") ? "1" : "0";
  } catch (e) {}
})();
