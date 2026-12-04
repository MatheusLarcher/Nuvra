// Anima uma linha da ilustração: enviando → neste computador → só na nuvem.
// Parada para quem pediu menos movimento.
(function () {
  if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  document.querySelectorAll('[data-ciclo]').forEach(function (li) {
    var passos = JSON.parse(li.getAttribute('data-ciclo'));
    var img = li.querySelector('img');
    var estado = li.querySelector('.estado');
    var i = 0;
    setInterval(function () {
      i = (i + 1) % passos.length;
      img.src = passos[i][0];
      estado.textContent = passos[i][1];
    }, 2600);
  });
})();
