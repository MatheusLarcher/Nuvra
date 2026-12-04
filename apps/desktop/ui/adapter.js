// Ponte entre a tela e o serviço. A tela só lê o retrato do estado e pede ações;
// quem decide envio, exclusão e cache é o serviço (via o lado nativo do app).
//
// Retrato (snapshot): { servico, estado, conta:{conectada,email}, pausa_ate, resumo:{arquivos_nuvem,
//   bytes_local}, transferencias:[{id,nome,direcao,feitos,total,bps}], avisos:[{id,tipo,...}],
//   historico:[{ts,tipo,nome,bytes,detalhe}], prefs:{...}, fora:[...], versao }
(function () {
  function tauri() {
    const t = window.__TAURI__;
    if (!t || !t.core || !t.event) return null;
    return {
      modo: 'real',
      estado: () => t.core.invoke('estado'),
      acao: (nome, args) => t.core.invoke('acao', { nome, args: args || {} }),
      ouvir: (cb) => t.event.listen('nuvra://estado', (e) => cb(e.payload)),
      aoFocar: (cb) => t.event.listen('nuvra://foco', (e) => cb(e.payload)),
      aoErro: (cb) => t.event.listen('nuvra://erro', (e) => cb(e.payload)),
    };
  }

  function indisponivel() {
    const vazio = { servico: false, estado: 'sem_servico', conta: { conectada: false }, transferencias: [], avisos: [], historico: [], prefs: {}, fora: [] };
    return {
      modo: 'sem-ponte',
      estado: async () => vazio,
      acao: async () => { throw new Error('sem ponte'); },
      ouvir: () => {},
      aoFocar: () => {},
    };
  }

  window.Ponte = tauri() || window.NuvraSimulado || indisponivel();
})();
