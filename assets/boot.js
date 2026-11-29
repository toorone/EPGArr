/* The page's values (a data block; the Content-Security-Policy allows no inline scripts). */
(function () {
  var el = document.getElementById('epg-data');
  if (el) Object.assign(window, JSON.parse(el.textContent));
})();
