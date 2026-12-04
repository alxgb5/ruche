// Live updates: the server tells when something changed, the page then asks for its fresh parts.
// Searches and filters, which are kept across those updates, and the output panel of the Jobs page.
// Without this script (or without EventSource) every page still works, with a manual reload.
(function () {
  if (!window.EventSource || !window.htmx) { return; }
  var source = new EventSource("/events");
  var waiting = null;
  source.addEventListener("changed", function () {
    window.htmx.trigger(document.body, "ruche:changed");
  });
  // A runner only printed: the output panel follows, at most twice a second.
  source.addEventListener("output", function () {
    if (waiting) { return; }
    waiting = window.setTimeout(function () {
      waiting = null;
      window.htmx.trigger(document.body, "ruche:output");
    }, 500);
  });
})();

// The search and filters of a list. They stay outside the part that is replaced; their values are
// kept for the tab, so that a reload (or the return after "Connect") does not lose them.
(function () {
  function filter(options) {
    var fields = options.fields.map(function (id) { return document.getElementById(id); });
    if (!fields[0]) { return; }
    var KEY = "ruche-filters-" + options.fields[0];
    var scrolled = 0;
    var search = fields[0];
    var choice = fields[1];
    try {
      var saved = JSON.parse(window.sessionStorage.getItem(KEY) || "{}");
      fields.forEach(function (f) { if (typeof saved[f.id] === "string") { f.value = saved[f.id]; } });
    } catch (e) { /* storage refused: nothing is kept */ }
    search.hidden = false;
    var bar = options.bar && document.getElementById(options.bar);

    function apply() {
      var rows = document.querySelectorAll(options.rows);
      var text = search.value.trim().toLowerCase();
      var count = 0;
      rows.forEach(function (row) {
        var match = options.text(row).toLowerCase().indexOf(text) !== -1 &&
          (!choice || !choice.value || row.getAttribute(options.attribute) === choice.value);
        row.hidden = !match;
        if (match) { count += 1; }
      });
      var filtering = fields.some(function (f) { return f.value.trim() !== ""; });
      if (bar) { bar.hidden = rows.length === 0 && !filtering; }
      var shown = options.shown && document.getElementById(options.shown);
      if (shown) { shown.textContent = filtering ? count + " of " + rows.length + " shown" : ""; }
      var none = document.getElementById(options.none);
      if (none) { none.hidden = rows.length === 0 || count > 0; }
    }
    function box() { return options.box && document.querySelector(options.box); }

    fields.forEach(function (field) {
      field.addEventListener("input", function () {
        try {
          var values = {};
          fields.forEach(function (f) { values[f.id] = f.value; });
          window.sessionStorage.setItem(KEY, JSON.stringify(values));
        } catch (e) { /* not kept */ }
        apply();
        if (box()) { box().scrollTop = 0; }
      });
    });
    // A live update replaces the list: filter the new one, and stay where the reader was.
    document.body.addEventListener("htmx:beforeSwap", function () {
      if (box()) { scrolled = box().scrollTop; }
    });
    document.body.addEventListener("htmx:afterSwap", function () {
      apply();
      if (box()) { box().scrollTop = scrolled; }
    });
    apply();
  }

  filter({
    fields: ["repo-search", "repo-visibility"], bar: "repo-filters", shown: "repo-shown",
    none: "repo-none", rows: "#repo-list tr[data-repo]", box: "#repo-list .repo-scroll",
    attribute: "data-visibility", text: function (row) { return row.dataset.repo; }
  });
  filter({
    fields: ["card-search"], none: "card-none", rows: "article[data-connected]",
    text: function (card) { return card.dataset.connected; }
  });
  filter({
    fields: ["job-search", "job-status"], bar: "job-filters", none: "job-none",
    rows: "li[data-row]", attribute: "data-status", text: function (row) { return row.textContent; }
  });
})();

// The output of a runner, on the Jobs page: follow the newest line, find, wrap, full screen.
(function () {
  var panel = document.getElementById("logs");
  if (!panel) { return; }
  var page = panel.closest("main");
  var output = panel.closest(".output");
  var find = document.getElementById("log-find");
  var count = document.getElementById("log-count");
  var followButton = document.getElementById("log-follow");
  var wrapButton = document.getElementById("log-wrap");
  var fullButton = document.getElementById("log-full");
  var follow = true, top = 0, left = 0, match = -1, last = null;
  output.querySelector(".logtools").hidden = false;

  function pre() { return panel.querySelector("pre"); }
  function current() {
    var log = panel.querySelector("[data-log]");
    return log && log.dataset.log;
  }
  function press(button, on) { button.setAttribute("aria-pressed", on ? "true" : "false"); }
  function setFollow(on) {
    follow = on;
    press(followButton, on);
    var box = pre();
    if (on && box) { box.scrollTop = box.scrollHeight; }
  }
  function mark() {
    var id = current();
    document.querySelectorAll("a[data-runner]").forEach(function (link) {
      var selected = link.dataset.runner === id;
      link.parentElement.classList.toggle("selected", selected);
      if (selected) { link.setAttribute("aria-current", "true"); } else { link.removeAttribute("aria-current"); }
    });
  }
  function search() {
    var text = find.value.trim().toLowerCase();
    var found = [];
    panel.querySelectorAll(".line").forEach(function (line) {
      var hit = text !== "" && line.textContent.toLowerCase().indexOf(text) !== -1;
      line.classList.toggle("match", hit);
      if (hit) { found.push(line); }
    });
    count.textContent = text === "" ? "" : found.length + " lines";
    return found;
  }
  function refresh() {
    var log = panel.querySelector("[data-log]");
    // A runner that ended: keep the last lines this page received.
    if (log && log.hasAttribute("data-gone") && !log.querySelector("pre") && last && last.id === log.dataset.log) {
      log.appendChild(last.lines);
    }
    var box = pre();
    if (box) {
      box.scrollTop = follow ? box.scrollHeight : top;
      box.scrollLeft = left;
      last = { id: current(), lines: box };
    }
    search();
    mark();
  }

  new window.MutationObserver(refresh).observe(panel, { childList: true });
  document.body.addEventListener("htmx:afterSwap", mark);
  panel.addEventListener("scroll", function (event) {
    var box = event.target;
    top = box.scrollTop;
    left = box.scrollLeft;
    var atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < 8;
    if (atEnd !== follow) { follow = atEnd; press(followButton, atEnd); }
  }, true);
  document.addEventListener("click", function (event) {
    var link = event.target.closest("a[data-runner]");
    if (!link) { return; }
    page.classList.add("open");
    top = 0;
    left = 0;
    setFollow(true);
    window.history.replaceState(null, "", link.getAttribute("href"));
  });
  document.getElementById("log-back").addEventListener("click", function () {
    page.classList.remove("open");
    window.history.replaceState(null, "", "/jobs");
  });
  followButton.addEventListener("click", function () { setFollow(!follow); });
  wrapButton.addEventListener("click", function () {
    press(wrapButton, !output.classList.toggle("nowrap"));
  });
  function full(on) {
    output.classList.toggle("full", on);
    press(fullButton, on);
  }
  fullButton.addEventListener("click", function () { full(!output.classList.contains("full")); });
  document.addEventListener("keydown", function (event) {
    if (event.key === "Escape") { full(false); }
  });
  find.addEventListener("input", function () { match = -1; search(); });
  // Enter goes to the next line that matches.
  find.addEventListener("keydown", function (event) {
    if (event.key !== "Enter") { return; }
    event.preventDefault();
    var found = search();
    if (!found.length) { return; }
    match = (match + 1) % found.length;
    setFollow(false);
    found[match].scrollIntoView({ block: "center" });
    count.textContent = (match + 1) + " of " + found.length + " lines";
  });
  refresh();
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
