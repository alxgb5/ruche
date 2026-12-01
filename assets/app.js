// Live updates: the server tells when something changed, the page then asks for its fresh parts.
// Without this script (or without EventSource) every page still works, with a manual reload.
(function () {
  if (!window.EventSource || !window.htmx) { return; }
  var source = new EventSource("/events");
  source.addEventListener("changed", function () {
    window.htmx.trigger(document.body, "ruche:changed");
  });
})();
