// Formatação pura (testada em node: tests/format.test.js).
(function (root) {
  const T = () => root.TEXTOS;

  function numero(n, casas) {
    return n.toLocaleString('pt-BR', { minimumFractionDigits: casas, maximumFractionDigits: casas });
  }

  /** 1536 → "1,5 KB"; 0 → "0 B". Base 1024, como o Dolphin. */
  function bytes(n) {
    if (!Number.isFinite(n) || n < 0) return '—';
    const u = ['B', 'KB', 'MB', 'GB', 'TB'];
    let i = 0;
    let v = n;
    while (v >= 1024 && i < u.length - 1) {
      v /= 1024;
      i++;
    }
    return `${numero(v, i === 0 || v >= 100 ? 0 : 1)} ${u[i]}`;
  }

  /** Velocidade medida; null = ainda não medida (nunca inventar). */
  function velocidade(bps) {
    if (bps == null || !Number.isFinite(bps)) return null;
    return `${bytes(bps)}/s`;
  }

  /** Tempo restante até `ate` (ms epoch) a partir de `agora`. Arredonda para cima por minuto. */
  function resta(ate, agora) {
    const min = Math.max(0, Math.ceil((ate - agora) / 60000));
    return T().tempo.resta(Math.floor(min / 60), min % 60);
  }

  function relativo(ts, agora) {
    const min = Math.floor((agora - ts) / 60000);
    if (min < 1) return T().tempo.agora;
    if (min < 60) return T().tempo.min(min);
    return T().tempo.h(Math.floor(min / 60));
  }

  function hora(ts) {
    const d = new Date(ts);
    return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
  }

  function inicioDoDia(ts) {
    const d = new Date(ts);
    d.setHours(0, 0, 0, 0);
    return d.getTime();
  }

  function diaRotulo(ts, agora) {
    const hoje = inicioDoDia(agora);
    const dia = inicioDoDia(ts);
    if (dia === hoje) return T().secao.hoje;
    if (hoje - dia <= 86400000 + 3600000 && hoje - dia >= 86400000 - 3600000) return T().secao.ontem;
    return new Date(ts).toLocaleDateString('pt-BR', { weekday: 'long', day: 'numeric', month: 'long' });
  }

  function quantos(n, singular, plural) {
    return `${n.toLocaleString('pt-BR')} ${n === 1 ? singular : plural}`;
  }

  const TRINTA_DIAS = 30 * 86400000;

  /** Histórico dos últimos 30 dias, mais novo primeiro, filtrado por tipo. */
  function historico30(itens, agora, filtro) {
    return itens
      .filter((e) => agora - e.ts <= TRINTA_DIAS)
      .filter((e) => !filtro || filtro === 'tudo' || e.tipo === filtro)
      .sort((a, b) => b.ts - a.ts);
  }

  const api = { bytes, velocidade, resta, relativo, hora, diaRotulo, quantos, historico30, TRINTA_DIAS };
  root.Formato = api;
  if (typeof module !== 'undefined') module.exports = api;
})(typeof window !== 'undefined' ? window : globalThis);
