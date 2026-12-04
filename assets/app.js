// Live updates: the server tells when something changed, the page then asks for its fresh parts.
// Search and filters of the repository list, which are kept across those updates.
// Without this script (or without EventSource) every page still works, with a manual reload.
(function () {
  if (!window.EventSource || !window.htmx) { return; }
  var source = new EventSource("/events");
  source.addEventListener("changed", function () {
    window.htmx.trigger(document.body, "ruche:changed");
  });
})();

(function () {
  var bar = document.getElementById("repo-filters");
  if (!bar) { return; }
  var search = document.getElementById("repo-search");
  var visibility = document.getElementById("repo-visibility");
  var shown = document.getElementById("repo-shown");
  var fields = [search, visibility];
  var KEY = "ruche-repo-filters";
  var scrolled = 0;

  // Kept for the tab, so that a reload (or the return after "Connect") does not lose them.
  function restore() {
    try {
      var saved = JSON.parse(window.sessionStorage.getItem(KEY) || "{}");
      fields.forEach(function (f) { if (typeof saved[f.id] === "string") { f.value = saved[f.id]; } });
    } catch (e) { /* storage refused: nothing is kept */ }
  }
  function save() {
    try {
      var values = {};
      fields.forEach(function (f) { values[f.id] = f.value; });
      window.sessionStorage.setItem(KEY, JSON.stringify(values));
    } catch (e) { /* storage refused: nothing is kept */ }
  }
  function apply() {
    var rows = document.querySelectorAll("#repo-list tr[data-repo]");
    var text = search.value.trim().toLowerCase();
    var count = 0;
    rows.forEach(function (row) {
      var match = row.dataset.repo.toLowerCase().indexOf(text) !== -1 &&
        (!visibility.value || row.dataset.visibility === visibility.value);
      row.hidden = !match;
      if (match) { count += 1; }
    });
    var filtering = fields.some(function (f) { return f.value.trim() !== ""; });
    bar.hidden = rows.length === 0;
    shown.textContent = filtering ? count + " of " + rows.length + " shown" : "";
    var none = document.getElementById("repo-none");
    if (none) { none.hidden = rows.length === 0 || count > 0; }
  }
  function box() { return document.querySelector("#repo-list .repo-scroll"); }

  bar.addEventListener("input", function () {
    save();
    apply();
    if (box()) { box().scrollTop = 0; }
  });
  // A live update replaces the list: filter the new one, and stay where the reader was.
  document.body.addEventListener("htmx:oobBeforeSwap", function () {
    if (box()) { scrolled = box().scrollTop; }
  });
  document.body.addEventListener("htmx:oobAfterSwap", function () {
    apply();
    if (box()) { box().scrollTop = scrolled; }
  });
  restore();
  apply();
})();

// The output of a runner, in a panel beside the dashboard: it stays at the newest line unless the
// reader scrolled up, and closes with its button or Escape.
(function () {
  var panel = document.getElementById("logs");
  if (!panel) { return; }
  var follow = true, top = 0, inside = false, opened = null;
  function output() { return panel.querySelector("pre"); }
  function close() {
    panel.textContent = "";
    var link = opened && document.querySelector('a[href="' + opened + '"]');
    if (link) { link.focus(); }
    opened = null;
    inside = false;
  }
  document.addEventListener("click", function (event) {
    var link = event.target.closest('a[hx-target="#logs"]');
    if (link) { opened = link.getAttribute("href"); follow = true; inside = true; }
    if (event.target.closest("[data-close-log]")) { close(); }
  });
  document.addEventListener("keydown", function (event) {
    if (event.key === "Escape" && panel.firstChild) { close(); }
  });
  document.addEventListener("focusin", function (event) { inside = panel.contains(event.target); });
  panel.addEventListener("scroll", function (event) {
    var box = event.target;
    follow = box.scrollHeight - box.scrollTop - box.clientHeight < 8;
    top = box.scrollTop;
  }, true);
  new window.MutationObserver(function () {
    var box = output();
    if (box) { box.scrollTop = follow ? box.scrollHeight : top; }
    var button = panel.querySelector("[data-close-log]");
    if (button && inside && !panel.contains(document.activeElement)) { button.focus({ preventScroll: true }); }
  }).observe(panel, { childList: true });
})();

// Running times keep counting between two updates of the page.
(function () {
  function text(secs) {
    if (secs < 60) { return secs + " s"; }
    if (secs < 3600) { return Math.floor(secs / 60) + " min"; }
    return Math.floor(secs / 3600) + " h";
  }
  window.setInterval(function () {
    document.querySelectorAll("[data-age]").forEach(function (el) {
      if (!el.dataset.since) { el.dataset.since = Date.now() - Number(el.dataset.age) * 1000; }
      el.textContent = text(Math.floor((Date.now() - Number(el.dataset.since)) / 1000));
    });
  }, 1000);
})();
