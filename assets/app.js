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
  var connection = document.getElementById("repo-connection"); // absent in some modes
  var shown = document.getElementById("repo-shown");
  var fields = [search, visibility, connection].filter(Boolean);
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
        (!visibility.value || row.dataset.visibility === visibility.value) &&
        (!connection || !connection.value || row.dataset.connection === connection.value);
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
