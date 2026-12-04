// Serviço SIMULADO, só para o mockup (abre com ?simulado fora do app). No app real a Ponte é o
// Tauri e este arquivo fica inerte. Nada aqui toca arquivo, rede ou conta.
(function () {
  if (window.__TAURI__ || !new URLSearchParams(location.search).has('simulado')) return;

  const H = 3600000;
  const D = 86400000;
  const agora = () => Date.now();
  const ouvintes = [];
  const focos = [];
  let tick = null;

  function historicoBase() {
    const t = agora();
    const nomes = [
      ['enviado', 'orcamento-cozinha.xlsx', 48231], ['enviado', 'IMG_2041.jpg', 3245112],
      ['baixado', 'manual-impressora.pdf', 8123400], ['liberado', 'Viagem 2025', 1932735283, '214 arquivos'],
      ['apagado', 'rascunho-antigo.odt', 22111], ['erro', 'video-aniversario.mp4', 0, 'Sem espaço no Google Drive'],
      ['enviado', 'notas-reuniao.md', 3120], ['baixado', 'contrato-aluguel.pdf', 412200],
      ['enviado', 'IMG_2042.jpg', 2980331], ['liberado', 'backup-celular.zip', 734003200],
      ['enviado', 'planilha-gastos.ods', 61200], ['baixado', 'apresentacao.odp', 5100230],
    ];
    const offs = [0.05, 0.4, 2.2, 5, 26, 27.5, 30, 50, 75, 200, 500, 800];
    return nomes.map(([tipo, nome, bytes, detalhe], i) => ({ ts: t - offs[i] * H, tipo, nome, bytes, detalhe }));
  }

  const base = {
    servico: true,
    conta: { conectada: true, email: null },
    pausa_ate: null,
    resumo: { arquivos_nuvem: 18342, bytes_local: 13314398618 },
    transferencias: [],
    avisos: [],
    fora: [{ id: 'f1', nome: 'node_modules', decision: 'keep_out', reason: 'name', files: 0 }],
    prefs: {
      pasta: '~/Nuvra/Google Drive', upload_kbps: 0, download_kbps: 0, auto_release_days: 30,
      loose_files_limit: 2000, iniciar_sistema: true, avisar_versao: true,
      excluded_folder_names: ['node_modules', '.git', 'venv', '.venv', '__pycache__', '.cache', 'target', '.gradle', '.tox'],
    },
    versao: '0.1.3',
  };
  let s = null;

  function estadoDe(x) {
    if (!x.servico) return 'sem_servico';
    if (!x.conta.conectada) return 'desconectado';
    if (x.pausa_ate && x.pausa_ate > agora()) return 'pausado';
    if (x.avisos.some((a) => a.tipo === 'falha')) return 'erro';
    if (x.transferencias.length) return 'sincronizando';
    return 'em_dia';
  }
  function retrato() {
    return JSON.parse(JSON.stringify({ ...s, estado: estadoDe(s) }));
  }
  function emitir() {
    const r = retrato();
    ouvintes.forEach((cb) => cb(r));
    parent !== window && parent.postMessage({ nuvraEstado: r.estado }, '*');
  }

  function transferenciasDemo() {
    return [
      { id: 't1', nome: 'IMG_2077.jpg', direcao: 'envio', feitos: 1200000, total: 3400000, bps: 1150000 },
      { id: 't2', nome: 'Projeto final/relatorio-anual.pdf', direcao: 'envio', feitos: 300000, total: 12500000, bps: null },
      { id: 't3', nome: 'manual-geladeira.pdf', direcao: 'download', feitos: 4100000, total: 6000000, bps: 2400000 },
    ];
  }

  const cenarios = {
    em_dia: () => ({}),
    sincronizando: () => ({ transferencias: transferenciasDemo() }),
    pausado: () => ({ pausa_ate: agora() + 1 * H + 42 * 60000 }),
    erro: () => ({ avisos: [{ id: 'a1', tipo: 'falha', item_id: 'i1', nome: 'video-aniversario.mp4', motivo: 'O Google Drive está sem espaço. Libere espaço na conta e toque em Tentar de novo.' }] }),
    desconectado: () => ({ conta: { conectada: false, email: null }, avisos: [{ id: 'conta', tipo: 'conta', revogada: true }] }),
    avisos: () => ({
      avisos: [
        { id: 'a2', tipo: 'lixeira', n: 128 },
        { id: 'f2', tipo: 'fora', nome: 'Fotos escaneadas', razao: 'count', arquivos: 2431 },
        { id: 'a3', tipo: 'recuperacao', seq: 3, nome: 'orcamento-cozinha.xlsx' },
        { id: 'a4', tipo: 'conflito', seq: 4, nome: 'notas.md', copia: 'notas (conflito deste PC 2026-12-04 14-02).md' },
        { id: 'a5', tipo: 'versao', versao: '0.2.0', url: 'https://github.com/', instalavel: true },
      ],
      fora: [...base.fora, { id: 'f2', nome: 'Fotos escaneadas', decision: 'pending', reason: 'count', files: 2431 }],
    }),
    sem_servico: () => ({ servico: false }),
    vazio: () => ({ historico: [], resumo: { arquivos_nuvem: 0, bytes_local: 0 } }),
  };

  function cenario(nome) {
    s = JSON.parse(JSON.stringify(base));
    s.historico = historicoBase();
    Object.assign(s, (cenarios[nome] || cenarios.em_dia)());
    clearInterval(tick);
    if (s.transferencias.length) {
      tick = setInterval(() => {
        s.transferencias.forEach((x) => {
          x.feitos = Math.min(x.total, x.feitos + (x.bps || 400000));
          if (x.bps == null && x.feitos > 1500000) x.bps = 820000;
        });
        const prontos = s.transferencias.filter((x) => x.feitos >= x.total);
        prontos.forEach((x) => s.historico.unshift({ ts: agora(), tipo: x.direcao === 'envio' ? 'enviado' : 'baixado', nome: x.nome, bytes: x.total }));
        s.transferencias = s.transferencias.filter((x) => x.feitos < x.total);
        if (!s.transferencias.length) clearInterval(tick);
        emitir();
      }, 1000);
    }
    emitir();
  }

  const espera = (ms) => new Promise((r) => setTimeout(r, ms));
  const acoes = {
    pausar: ({ horas }) => { s.pausa_ate = agora() + horas * H; },
    retomar: () => { s.pausa_ate = null; },
    conectar: () => { s.conta = { conectada: true, email: 'voce@exemplo.com' }; s.avisos = s.avisos.filter((a) => a.tipo !== 'conta'); },
    desconectar: () => { s.conta = { conectada: false, email: null }; s.avisos.unshift({ id: 'conta', tipo: 'conta', revogada: false }); },
    tentar_de_novo: ({ id }) => {
      const a = s.avisos.find((x) => x.id === id);
      s.avisos = s.avisos.filter((x) => x.id !== id);
      if (a) s.transferencias.push({ id: 't9', nome: a.nome, direcao: 'envio', feitos: 0, total: 48000000, bps: null });
    },
    decidir_pasta: ({ id, decisao }) => {
      s.avisos = s.avisos.filter((x) => x.id !== id);
      const f = s.fora.find((x) => x.id === id);
      if (f) f.decision = decisao;
      if (decisao === 'send') s.fora = s.fora.filter((x) => x.id !== id);
    },
    lixeira_confirmar: () => {
      s.avisos = s.avisos.filter((x) => x.tipo !== 'lixeira');
      s.historico.unshift({ ts: agora(), tipo: 'apagado', nome: '128 itens', bytes: 0, detalhe: 'lixeira do Google Drive' });
    },
    lixeira_desfazer: () => { s.avisos = s.avisos.filter((x) => x.tipo !== 'lixeira'); },
    escolher_pasta_liberar: () => ({ caminho: '/simulado/Google Drive/Fotos', nome: 'Fotos' }),
    previa_liberar: () => ({ arquivos: 1294, bytes: 6862018560, pulados: 37 }),
    liberar: () => { s.historico.unshift({ ts: agora(), tipo: 'liberado', nome: 'Fotos', bytes: 6862018560, detalhe: '1.294 arquivos' }); s.resumo.bytes_local -= 6862018560; },
    escolher_arquivo_baixar: () => ({ caminho: '/simulado/Google Drive/manual-tv.pdf', nome: 'manual-tv.pdf' }),
    baixar_agora: () => { s.transferencias.push({ id: 't8', nome: 'manual-tv.pdf', direcao: 'download', feitos: 0, total: 9000000, bps: null }); cenarioTick(); },
    salvar_prefs: ({ prefs }) => { Object.assign(s.prefs, prefs); },
    entendi: ({ seq }) => { s.avisos = s.avisos.filter((x) => x.seq !== seq); },
    versao_agora_nao: () => { s.avisos = s.avisos.filter((x) => x.tipo !== 'versao'); },
    procurar_versao: () => {
      const nova = { version: '0.2.0', url: 'https://github.com/' };
      if (!s.avisos.some((a) => a.tipo === 'versao')) s.avisos.push({ id: 'a5', tipo: 'versao', versao: nova.version, url: nova.url, instalavel: true });
      return { nova };
    },
    instalar_versao: ({ versao }) => new Promise((ok) => setTimeout(() => ok({ reabrir: true, versao }), 2500)),
  };
  function cenarioTick() {
    if (tick) clearInterval(tick);
    tick = setInterval(() => {
      s.transferencias.forEach((x) => { x.feitos = Math.min(x.total, x.feitos + 900000); x.bps = 900000; });
      s.transferencias = s.transferencias.filter((x) => x.feitos < x.total);
      if (!s.transferencias.length) clearInterval(tick);
      emitir();
    }, 1000);
  }

  window.NuvraSimulado = {
    modo: 'simulado',
    estado: async () => retrato(),
    acao: async (nome, args) => {
      await espera(120);
      if (!s.servico) throw new Error('O serviço não respondeu. Nada foi alterado.');
      const f = acoes[nome];
      const r = f ? f(args || {}) : null; // abrir_pasta, abrir_drive etc. não fazem nada na simulação
      emitir();
      return r === undefined ? {} : r;
    },
    ouvir: (cb) => ouvintes.push(cb),
    aoFocar: (cb) => focos.push(cb),
  };

  window.addEventListener('message', (e) => {
    const m = e.data || {};
    if (m.cenario) cenario(m.cenario);
    if (m.tema) document.documentElement.dataset.tema = m.tema;
    if (m.focar) focos.forEach((cb) => cb({ aviso: m.focar }));
  });
  cenario(new URLSearchParams(location.search).get('cenario') || 'em_dia');
})();
