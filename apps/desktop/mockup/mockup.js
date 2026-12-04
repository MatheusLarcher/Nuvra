// Controles do mockup: trocam o cenário e o tema da simulação dentro do app (postMessage).
const app = document.getElementById('app');
const botoes = [...document.querySelectorAll('#cen button')];
const temas = [...document.querySelectorAll('#tema button')];
const enviar = (m) => app.contentWindow.postMessage(m, '*');
function cenario(c) {
  enviar({ cenario: c });
  botoes.forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.c === c)));
}
function tema(t) {
  enviar({ tema: t });
  temas.forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.t === t)));
}
botoes.forEach((b) => (b.onclick = () => cenario(b.dataset.c)));
temas.forEach((b) => (b.onclick = () => tema(b.dataset.t)));
app.addEventListener('load', () => tema('escuro'));
document.getElementById('notif').onclick = () => {
  cenario('erro');
  setTimeout(() => enviar({ focar: 'a1' }), 250);
};
