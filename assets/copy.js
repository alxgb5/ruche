// "Copy" buttons: they appear only when this script runs. Without it, the text can be selected.
(function () {
  document.querySelectorAll("button[data-copy]").forEach(function (button) {
    var source = document.getElementById(button.getAttribute("data-copy"));
    if (!source) { return; }
    button.hidden = false;
    button.addEventListener("click", function () {
      var done = function () { button.textContent = "Copied"; };
      var select = function () {
        source.select();
        if (document.execCommand("copy")) { done(); }
      };
      if (navigator.clipboard) {
        navigator.clipboard.writeText(source.value).then(done, select);
      } else {
        select();
      }
    });
  });
})();
