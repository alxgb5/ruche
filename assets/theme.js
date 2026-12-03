// The colour theme, chosen in the top bar and kept in this browser. Loaded before the page is
// drawn, so the default colours do not flash. Without this script the default theme applies.
(function () {
  var KEY = "ruche-theme";
  var root = document.documentElement;
  function saved() {
    try { return window.localStorage.getItem(KEY) || ""; } catch (e) { return ""; }
  }
  function apply(name) {
    if (name) { root.setAttribute("data-theme", name); } else { root.removeAttribute("data-theme"); }
  }
  apply(saved());
  document.addEventListener("DOMContentLoaded", function () {
    var select = document.getElementById("theme");
    if (!select) { return; }
    select.value = saved();
    if (select.selectedIndex < 0) { select.value = ""; }
    select.hidden = false;
    select.addEventListener("change", function () {
      apply(select.value);
      try { window.localStorage.setItem(KEY, select.value); } catch (e) { /* not kept */ }
    });
  });
})();
