// Tela do Nuvra. Desenha o retrato vindo da Ponte e repassa cliques; nunca decide nada sobre arquivos.
(function () {
  const T = window.TEXTOS;
  const F = window.Formato;
  const P = window.Ponte;
  const $ = (id) => document.getElementById(id);

  let retrato = null;
  let filtro = 'tudo';
  let relogio = null;

  // ---------------------------------------------------------------- utilidades
  function texto(chave) {
    return chave.split('.').reduce((o, k) => (o ? o[k] : undefined), T);
  }
  function el(tag, attrs, ...filhos) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v == null || v === false) continue;
      if (k === 'class') e.className = v;
      else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
      else e.setAttribute(k, v === true ? '' : v);
    }
    for (const f of filhos.flat()) if (f != null && f !== false) e.append(f.nodeType ? f : document.createTextNode(String(f)));
    return e;
  }
  function icone(nome, cls) {
    const ns = 'http://www.w3.org/2000/svg';
    const s = document.createElementNS(ns, 'svg');
    s.setAttribute('class', 'i' + (cls ? ' ' + cls : ''));
    s.setAttribute('aria-hidden', 'true');
    const u = document.createElementNS(ns, 'use');
    u.setAttribute('href', '#i-' + nome);
    s.append(u);
    return s;
  }
  function botao(rotulo, onclick, cls, ic) {
    return el('button', { class: 'btn' + (cls ? ' ' + cls : ''), onclick }, ic ? icone(ic) : null, rotulo);
  }
  async function pedir(nome, args, ok) {
    try {
      const r = await P.acao(nome, args);
      if (ok) toast(typeof ok === 'function' ? ok(r) : ok);
      return r;
    } catch (e) {
      toast((e && e.message && e.message !== 'sem ponte' && e.message) || T.erro.sem_servico, 'erro');
      return null;
    }
  }

  // ---------------------------------------------------------------- conectar conta
  // Depois do clique, o botão vira "Continue no navegador" até a conta conectar: o login abre
  // numa aba do navegador que pode ficar atrás das outras janelas.
  const ESPERA_MAX = 10 * 60 * 1000;
  const TRAVA_CLIQUE = 4000;
  let esperaLogin = 0;
  const esperandoLogin = () => esperaLogin > 0 && Date.now() - esperaLogin < ESPERA_MAX;
  async function conectar() {
    if (esperandoLogin() && Date.now() - esperaLogin < TRAVA_CLIQUE) return;
    esperaLogin = Date.now();
    marcarConectar();
    if (retrato) desenharAvisos(retrato);
    setTimeout(marcarConectar, TRAVA_CLIQUE);
    if ((await pedir('conectar')) === null) {
      esperaLogin = 0;
      marcarConectar();
      if (retrato) desenharAvisos(retrato);
    }
  }
  function marcarConectar() {
    const esperando = esperandoLogin();
    const travado = esperando && Date.now() - esperaLogin < TRAVA_CLIQUE;
    document.querySelectorAll('[data-conectar]').forEach((b) => {
      b.classList.toggle('principal', !esperando);
      b.classList.toggle('esperando', esperando);
      b.disabled = travado;
      b.setAttribute('aria-busy', esperando ? 'true' : 'false');
      if (esperando) b.dataset.dica = 'login.de_novo';
      else delete b.dataset.dica;
      const uso = b.querySelector('use');
      if (uso) uso.setAttribute('href', esperando ? '#i-giro' : '#i-externo');
      b.querySelector('span').textContent = esperando ? T.login.esperando : T.acao.conectar;
    });
  }
  function botaoConectar() {
    const b = el('button', { class: 'btn principal', 'data-conectar': '', onclick: conectar },
      icone('externo'), el('span', {}, T.acao.conectar));
    setTimeout(marcarConectar);
    return b;
  }

  // ---------------------------------------------------------------- atualizar o app
  // Baixar, conferir e instalar leva alguns segundos; o botão fica ocupado até o app reabrir
  // na versão nova (ou até o erro aparecer).
  let atualizando = false;
  async function atualizar(versao) {
    if (atualizando) return;
    atualizando = true;
    if (retrato) desenharAvisos(retrato);
    const r = await pedir('instalar_versao', { versao });
    if (r && r.reabrir) {
      toast(T.versao.reabrindo(r.versao));
      return;
    }
    atualizando = false;
    if (retrato) desenharAvisos(retrato);
  }
  function botaoAtualizar(versao) {
    return el('button', {
      class: 'btn ' + (atualizando ? 'esperando' : 'principal'),
      disabled: atualizando,
      'aria-busy': atualizando ? 'true' : 'false',
      onclick: () => atualizar(versao),
    }, icone(atualizando ? 'giro' : 'pacote'), atualizando ? T.acao.atualizando : T.acao.atualizar);
  }

  // ---------------------------------------------------------------- textos fixos
  function aplicarTextosFixos() {
    document.querySelectorAll('[data-t]').forEach((n) => (n.textContent = texto(n.dataset.t)));
    document.querySelectorAll('[data-dica]').forEach((n) => {
      if (n.getAttribute('aria-label') === '') n.setAttribute('aria-label', texto(n.dataset.dica));
    });
  }

  // ---------------------------------------------------------------- dica própria (rápida)
  function dicas() {
    const d = $('dica');
    let alvo = null;
    let t = null;
    const mostrar = (n) => {
      alvo = n;
      clearTimeout(t);
      t = setTimeout(() => {
        if (alvo !== n) return;
        d.textContent = n.dataset.dicaTexto || texto(n.dataset.dica) || '';
        const r = n.getBoundingClientRect();
        d.classList.add('on');
        const w = d.offsetWidth;
        const x = Math.min(Math.max(8, r.left + r.width / 2 - w / 2), window.innerWidth - w - 8);
        const y = r.bottom + 6 + d.offsetHeight > window.innerHeight ? r.top - d.offsetHeight - 6 : r.bottom + 6;
        d.style.left = x + 'px';
        d.style.top = y + 'px';
      }, 150);
    };
    const esconder = () => {
      alvo = null;
      clearTimeout(t);
      d.classList.remove('on');
    };
    document.addEventListener('pointerover', (e) => {
      const n = e.target.closest('[data-dica],[data-dica-texto]');
      if (n) mostrar(n); else if (alvo) esconder();
    });
    document.addEventListener('focusin', (e) => {
      const n = e.target.closest('[data-dica],[data-dica-texto]');
      if (n && n.matches(':focus-visible')) mostrar(n); else esconder();
    });
    document.addEventListener('pointerdown', esconder);
    document.addEventListener('keydown', (e) => e.key === 'Escape' && esconder());
  }

  // ---------------------------------------------------------------- toast e modal próprios
  function toast(msg, tipo, acao) {
    const t = el('div', { class: 'toast' + (tipo ? ' ' + tipo : ''), role: tipo === 'erro' ? 'alert' : 'status' }, el('span', {}, msg));
    if (acao) t.append(botao(acao.rotulo, () => { acao.fazer(); t.remove(); }));
    $('toasts').append(t);
    setTimeout(() => t.remove(), acao ? 10000 : 4000);
  }

  let focoAntes = null;
  function modal({ titulo, paragrafos, acoes }) {
    focoAntes = document.activeElement;
    $('modal-titulo').textContent = titulo;
    const corpo = $('modal-texto');
    corpo.replaceChildren(...paragrafos.map((p) => el('p', {}, p)));
    const linha = $('modal-acoes');
    linha.replaceChildren(
      ...acoes.map((a) => botao(a.rotulo, async () => { fecharModal(); if (a.fazer) await a.fazer(); }, a.cls)),
    );
    $('fundo-modal').hidden = false;
    (linha.querySelector('.principal') || linha.lastElementChild).focus();
  }
  function fecharModal() {
    $('fundo-modal').hidden = true;
    if (focoAntes && focoAntes.focus) focoAntes.focus();
  }
  function prenderFoco(e) {
    if ($('fundo-modal').hidden) return;
    if (e.key === 'Escape') return fecharModal();
    if (e.key !== 'Tab') return;
    const f = [...$('modal').querySelectorAll('button')];
    const i = f.indexOf(document.activeElement);
    if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); }
    else if (!e.shiftKey && i === f.length - 1) { e.preventDefault(); f[0].focus(); }
  }

  // ---------------------------------------------------------------- topo
  const GLIFO = {
    em_dia: 'nuvem-ok', sincronizando: 'nuvem-sinc', pausado: 'nuvem-pausa', erro: 'nuvem-x',
    desconectado: 'nuvem-x', sem_servico: 'nuvem-x', carregando: 'nuvem',
  };

  function desenharTopo(r) {
    const agora = Date.now();
    const estado = r.estado;
    $('janela').dataset.estado = estado;
    $('glifo-uso').setAttribute('href', '#i-' + (GLIFO[estado] || 'nuvem'));
    $('estado-titulo').textContent = T.estado[estado];
    const sub = $('estado-sub');
    const res = r.resumo || {};
    const avisosErro = (r.avisos || []).filter((a) => a.tipo === 'falha').length;
    if (estado === 'em_dia') {
      sub.replaceChildren(
        el('span', { class: 'num' }, F.quantos(res.arquivos_nuvem || 0, 'arquivo', 'arquivos')), ' na nuvem · ',
        el('span', { class: 'num' }, F.bytes(res.bytes_local || 0)), ' nesta máquina',
      );
    } else if (estado === 'sincronizando') sub.textContent = T.sub.sincronizando((r.transferencias || []).length);
    else if (estado === 'pausado') sub.textContent = T.sub.pausado(F.resta(r.pausa_ate, agora));
    else if (estado === 'erro') sub.textContent = T.sub.erro(avisosErro || 1);
    else sub.textContent = T.sub[estado] || '';

    // horizonte: progresso medido (bytes feitos / total) ou cheio no estado
    const h = $('horizonte');
    const tr = r.transferencias || [];
    const total = tr.reduce((s, x) => s + (x.total || 0), 0);
    const feitos = tr.reduce((s, x) => s + (x.feitos || 0), 0);
    h.classList.toggle('sem-total', estado === 'sincronizando' && !total);
    h.style.width = estado === 'sincronizando' && total ? Math.max(2, (feitos / total) * 100) + '%' : '';

    const pausado = estado === 'pausado';
    $('pausa-uso').setAttribute('href', pausado ? '#i-play' : '#i-pausa');
    $('pausa-rot').textContent = pausado ? T.acao.retomar_curto : T.acao.pausar;
    $('btn-pausa').classList.toggle('principal', pausado);
    $('btn-pausa').dataset.dica = pausado ? 'acao.retomar' : 'dica.pausar';
    const desconectado = estado === 'desconectado';
    $('btn-conectar').hidden = !desconectado;
    if (!desconectado && esperaLogin) esperaLogin = 0;
    marcarConectar();
    $('btn-pausa').disabled = desconectado || estado === 'sem_servico';
    // pausado = nada é liberado (o serviço também recusa); baixar na hora continua
    $('btn-liberar').disabled = desconectado || pausado || estado === 'sem_servico';
    $('btn-baixar').disabled = desconectado || estado === 'sem_servico';
    document.title = estado === 'em_dia' ? 'Nuvra' : `Nuvra — ${T.estado[estado]}`;
  }

  // ---------------------------------------------------------------- avisos
  function desenharAvisos(r) {
    const lista = r.avisos || [];
    $('sec-avisos').hidden = lista.length === 0;
    $('n-avisos').textContent = lista.length ? String(lista.length) : '';
    $('avisos').replaceChildren(...lista.map(aviso));
  }

  function aviso(a) {
    const A = T.aviso;
    let cls = '';
    let ic = 'alerta';
    let titulo = '';
    let corpo = '';
    let acoes = [];
    switch (a.tipo) {
      case 'conta':
        ic = 'nuvem-x';
        titulo = a.revogada ? A.conta_titulo : A.conta_nova_titulo;
        corpo = esperandoLogin() ? T.login.esperando_texto : a.revogada ? A.conta_texto : A.conta_nova_texto;
        acoes = [botaoConectar()];
        break;
      case 'falha':
        titulo = A.falha_titulo(a.nome);
        corpo = a.motivo;
        acoes = [
          botao(T.acao.tentar_de_novo, () => pedir('tentar_de_novo', { id: a.id }, T.acao.tentar_de_novo + '…')),
          a.item_id ? botao(T.acao.mostrar_na_pasta, () => pedir('mostrar_na_pasta', { item_id: a.item_id })) : null,
        ];
        break;
      case 'fora':
        cls = 'alerta';
        ic = 'fora';
        titulo = A.fora_titulo(a.nome);
        corpo = a.razao === 'name' ? A.fora_nome : A.fora_conta(a.arquivos.toLocaleString('pt-BR'));
        acoes = [
          botao(T.acao.manter_fora, () => pedir('decidir_pasta', { id: a.id, decisao: 'keep_out' }, T.config.salvo)),
          botao(T.acao.enviar_mesmo_assim, () => pedir('decidir_pasta', { id: a.id, decisao: 'send' }, T.config.salvo)),
        ];
        break;
      case 'lixeira':
        cls = 'alerta';
        ic = 'lixeira';
        titulo = A.lixeira_titulo(a.n);
        corpo = A.lixeira_texto;
        acoes = [
          botao(T.acao.desfazer, () => pedir('lixeira_desfazer', {}, T.acao.desfazer)),
          botao(T.acao.mandar_lixeira, () => pedir('lixeira_confirmar'), 'perigo'),
        ];
        break;
      case 'recuperacao':
        cls = 'info';
        ic = 'salva';
        titulo = A.recuperacao_titulo(a.nome);
        corpo = A.recuperacao_texto;
        acoes = [
          botao(T.acao.abrir_recuperacao, () => pedir('abrir_recuperacao')),
          botao(T.acao.entendi, () => pedir('entendi', { seq: a.seq })),
        ];
        break;
      case 'conflito':
        cls = 'info';
        ic = 'copia';
        titulo = A.conflito_titulo(a.nome);
        corpo = A.conflito_texto(a.copia);
        acoes = [
          botao(T.acao.abrir_pasta, () => pedir('abrir_pasta')),
          botao(T.acao.entendi, () => pedir('entendi', { seq: a.seq })),
        ];
        break;
      case 'versao':
        cls = 'info';
        ic = 'pacote';
        titulo = A.versao_titulo(a.versao);
        if (a.instalavel) {
          corpo = atualizando ? A.versao_instalando : A.versao_texto;
          acoes = [botaoAtualizar(a.versao)];
          if (!atualizando) acoes.push(botao(T.acao.agora_nao, () => pedir('versao_agora_nao', { versao: a.versao })));
        } else {
          corpo = A.versao_texto_pagina;
          acoes = [
            botao(T.acao.baixar_instalador, () => pedir('baixar_instalador', { url: a.url }), 'principal'),
            botao(T.acao.agora_nao, () => pedir('versao_agora_nao', { versao: a.versao })),
          ];
        }
        break;
      default:
        return null;
    }
    return el('article', { class: 'aviso ' + cls, id: 'aviso-' + a.id, tabindex: '-1' },
      el('span', { class: 'ic' }, icone(ic)),
      el('h3', {}, titulo),
      el('p', {}, corpo),
      el('div', { class: 'linha-acoes' }, acoes));
  }

  // ---------------------------------------------------------------- transferências
  function desenharTransferencias(r) {
    const lista = r.transferencias || [];
    const box = $('transferencias');
    if (!lista.length) return box.replaceChildren(el('p', { class: 'vazio' }, T.agora.vazio));
    box.replaceChildren(...lista.map((x) => {
      const pct = x.total ? Math.min(100, (x.feitos / x.total) * 100) : 0;
      const vel = F.velocidade(x.bps);
      const fill = el('span');
      fill.style.width = pct + '%'; // CSSOM: a CSP não permite atributo style inline
      return el('div', { class: 'transf' },
        el('div', { class: 'topo-l' },
          el('span', { class: 'dir', 'aria-label': x.direcao === 'envio' ? T.agora.enviando : T.agora.baixando },
            icone(x.direcao === 'envio' ? 'seta-cima' : 'seta-baixo')),
          el('span', { class: 'nome', 'data-dica-texto': x.nome }, x.nome),
          el('span', { class: 'med' }, `${T.agora.de(F.bytes(x.feitos), F.bytes(x.total))} · ${vel || T.agora.sem_velocidade}`)),
        el('div', { class: 'barra-prog', role: 'progressbar', 'aria-valuemin': '0', 'aria-valuemax': '100', 'aria-valuenow': String(Math.round(pct)), 'aria-label': x.nome },
          fill));
    }));
  }

  // ---------------------------------------------------------------- histórico
  const IC_HIST = { enviado: 'seta-cima', baixado: 'seta-baixo', liberado: 'hd', apagado: 'lixeira', erro: 'alerta', recuperado: 'salva', conflito: 'copia' };

  function desenharFiltros() {
    const tipos = ['tudo', 'enviado', 'baixado', 'liberado', 'apagado', 'erro'];
    $('filtros').replaceChildren(...tipos.map((t) => el('button', {
      class: 'chip', 'aria-pressed': String(filtro === t),
      onclick: () => { filtro = t; desenharFiltros(); desenharHistorico(retrato); },
    }, T.filtro[t])));
  }

  function desenharHistorico(r) {
    const agora = Date.now();
    const itens = F.historico30(r.historico || [], agora, filtro);
    const box = $('historico');
    if (!itens.length) {
      return box.replaceChildren(el('p', { class: 'vazio' }, filtro === 'tudo' ? T.historico.vazio : T.historico.vazio_filtro));
    }
    const blocos = [];
    let dia = null;
    let ul = null;
    for (const e of itens.slice(0, 300)) {
      const rot = F.diaRotulo(e.ts, agora);
      if (rot !== dia) {
        dia = rot;
        ul = el('ul', { class: 'hist' });
        blocos.push(el('h3', { class: 'dia' }, rot), ul);
      }
      const det = [T.historico[e.tipo], e.bytes ? F.bytes(e.bytes) : null, e.detalhe].filter(Boolean).join(' · ');
      ul.append(el('li', {},
        el('span', { class: 'tipo ' + e.tipo }, icone(IC_HIST[e.tipo] || 'nuvem')),
        el('span', { class: 'nome' }, e.nome),
        el('span', { class: 'hora' }, F.hora(e.ts)),
        el('span', { class: 'det' }, det)));
    }
    box.replaceChildren(...blocos);
  }

  // ---------------------------------------------------------------- pausa
  function menuPausa() {
    const m = $('menu-pausa');
    m.replaceChildren(el('h2', {}, T.pausa.titulo), ...T.pausa.opcoes.map((o) => el('button', {
      role: 'menuitem',
      onclick: async () => {
        fecharMenu();
        await pedir('pausar', { horas: o.horas }, T.pausa.pausado_toast(o.rotulo));
      },
    }, o.rotulo)));
  }
  function abrirMenu() {
    $('menu-pausa').hidden = false;
    $('btn-pausa').setAttribute('aria-expanded', 'true');
    $('menu-pausa').querySelector('button').focus();
  }
  function fecharMenu() {
    $('menu-pausa').hidden = true;
    $('btn-pausa').setAttribute('aria-expanded', 'false');
  }

  // ---------------------------------------------------------------- liberar e baixar
  async function liberarPasta() {
    const escolha = await pedir('escolher_pasta_liberar');
    if (!escolha || !escolha.caminho) return;
    const p = await pedir('previa_liberar', { caminho: escolha.caminho });
    if (!p) return;
    if (!p.arquivos) {
      return modal({ titulo: T.liberar.titulo(escolha.nome), paragrafos: [T.liberar.nada, p.pulados ? T.liberar.pulados(p.pulados) : null].filter(Boolean), acoes: [{ rotulo: T.acao.fechar, cls: 'principal' }] });
    }
    modal({
      titulo: T.liberar.titulo(escolha.nome),
      paragrafos: [T.liberar.texto(p.arquivos.toLocaleString('pt-BR'), F.bytes(p.bytes)), p.pulados ? T.liberar.pulados(p.pulados) : null].filter(Boolean),
      acoes: [
        { rotulo: T.acao.cancelar },
        { rotulo: T.acao.liberar(F.bytes(p.bytes)), cls: 'principal', fazer: () => pedir('liberar', { caminho: escolha.caminho }) },
      ],
    });
  }
  async function baixarArquivo() {
    const escolha = await pedir('escolher_arquivo_baixar');
    if (!escolha || !escolha.caminho) return;
    await pedir('baixar_agora', { caminho: escolha.caminho }, T.baixar.iniciado(escolha.nome));
  }

  // ---------------------------------------------------------------- configurações
  function abrirConfig() {
    desenharConfig(retrato);
    $('painel-config').hidden = false;
    $('btn-config-voltar').focus();
  }
  function fecharConfig() {
    $('painel-config').hidden = true;
    $('btn-config').focus();
  }
  async function salvar(parcial) {
    const r = await pedir('salvar_prefs', { prefs: parcial });
    if (r) toast(T.config.salvo);
  }

  function campoLimite(rotulo, chave, prefs) {
    const id = 'lim-' + chave;
    const valor = prefs[chave] || 0;
    const num = el('input', { type: 'number', id, min: '1', step: '1', value: valor || '', hidden: !valor, 'aria-label': `${rotulo} (${T.config.limite_kb})` });
    const sel = el('select', { 'aria-label': rotulo, onchange: () => {
      const livre = sel.value === '0';
      num.hidden = livre;
      if (livre) salvar({ [chave]: 0 });
      else { num.value = num.value || '1024'; num.focus(); salvar({ [chave]: Number(num.value) }); }
    } }, el('option', { value: '0', selected: !valor }, T.config.sem_limite), el('option', { value: '1', selected: !!valor }, T.config.limite_kb));
    num.addEventListener('change', () => {
      const n = Math.floor(Number(num.value));
      if (!(n >= 1)) return toast(T.config.erro_salvar, 'erro');
      salvar({ [chave]: n });
    });
    return el('div', { class: 'campo' }, el('span', { class: 'rot' }, rotulo), sel, num);
  }

  function desenharConfig(r) {
    const C = T.config;
    const p = r.prefs || {};
    const conta = r.conta || {};
    const nomes = p.excluded_folder_names || [];
    const novoNome = el('input', { type: 'text', 'aria-label': C.fora_adicionar, placeholder: C.fora_adicionar });
    const adicionarNome = () => {
      const v = novoNome.value.trim();
      if (!v || nomes.includes(v)) return;
      salvar({ excluded_folder_names: [...nomes, v] });
    };
    novoNome.addEventListener('keydown', (e) => e.key === 'Enter' && adicionarNome());

    const dias = el('input', { type: 'number', min: '1', max: '3650', value: p.auto_release_days || 30, disabled: !p.auto_release_days, 'aria-label': `${C.liberar_depois} (${C.liberar_dias_sufixo})` });
    dias.addEventListener('change', () => {
      const n = Math.floor(Number(dias.value));
      if (!(n >= 1)) return toast(C.erro_salvar, 'erro');
      salvar({ auto_release_days: n });
    });
    const liberaAuto = el('input', { type: 'checkbox', class: 'interruptor', id: 'chk-libera', checked: !!p.auto_release_days, onchange: (e) => {
      dias.disabled = !e.target.checked;
      salvar({ auto_release_days: e.target.checked ? Number(dias.value) || 30 : 0 });
    } });
    const limite = el('input', { type: 'number', min: '1', value: p.loose_files_limit || 2000, 'aria-label': C.fora_limite });
    limite.addEventListener('change', () => {
      const n = Math.floor(Number(limite.value));
      if (!(n >= 1)) return toast(C.erro_salvar, 'erro');
      salvar({ loose_files_limit: n });
    });

    const interruptor = (id, rotulo, chave) => el('div', { class: 'campo' },
      el('label', { for: id }, rotulo),
      el('input', { type: 'checkbox', class: 'interruptor', id, checked: !!p[chave], onchange: (e) => salvar({ [chave]: e.target.checked }) }));

    $('config-corpo').replaceChildren(
      el('div', { class: 'grupo' }, el('h2', {}, C.conta),
        el('p', { class: 'ajuda' }, conta.conectada ? C.conta_conectada(conta.email) : C.conta_nenhuma),
        conta.conectada
          ? botao(T.acao.desconectar, () => modal({
            titulo: C.desconectar_titulo,
            paragrafos: [C.desconectar_texto],
            acoes: [{ rotulo: T.acao.cancelar }, { rotulo: T.acao.desconectar, cls: 'perigo', fazer: () => pedir('desconectar') }],
          }), 'perigo')
          : botaoConectar()),
      el('div', { class: 'grupo' }, el('h2', {}, C.pasta),
        el('div', { class: 'campo' }, el('span', { class: 'caminho' }, p.pasta || '~/Nuvra/Google Drive'),
          botao(T.acao.alterar_pasta, () => pedir('alterar_pasta')))),
      el('div', { class: 'grupo' }, el('h2', {}, C.velocidade),
        campoLimite(C.envio, 'upload_kbps', p), campoLimite(C.download, 'download_kbps', p)),
      el('div', { class: 'grupo' }, el('h2', {}, C.espaco),
        el('div', { class: 'campo' }, el('label', { for: 'chk-libera' }, C.liberar_auto), liberaAuto),
        el('div', { class: 'campo' }, el('span', { class: 'rot' }, C.liberar_depois), dias, el('span', {}, C.liberar_dias_sufixo)),
        el('p', { class: 'ajuda' }, C.liberar_ajuda)),
      el('div', { class: 'grupo' }, el('h2', {}, C.fora),
        el('div', { class: 'campo' }, el('span', { class: 'rot' }, C.fora_limite), limite),
        el('p', { class: 'ajuda' }, C.fora_limite_ajuda),
        el('p', { class: 'ajuda' }, C.fora_nomes),
        el('div', { class: 'etiquetas' }, nomes.map((n) => el('span', { class: 'etiqueta' }, n,
          el('button', { 'aria-label': `Remover ${n}`, onclick: () => salvar({ excluded_folder_names: nomes.filter((x) => x !== n) }) }, icone('x'))))),
        el('div', { class: 'campo' }, novoNome, botao(C.fora_adicionar, adicionarNome, null, 'mais')),
        el('p', { class: 'ajuda' }, C.fora_lista),
        (r.fora || []).length
          ? el('div', {}, r.fora.map((f) => el('div', { class: 'fora-item' },
            el('span', { class: 'n' }, f.nome),
            el('select', { 'aria-label': f.nome, onchange: (e) => pedir('decidir_pasta', { id: f.id, decisao: e.target.value }, C.salvo) },
              f.decision === 'pending' ? el('option', { value: '', selected: true, disabled: true }, C.fora_decisao.pending) : null,
              el('option', { value: 'keep_out', selected: f.decision === 'keep_out' }, T.acao.manter_fora),
              el('option', { value: 'send', selected: f.decision === 'send' }, T.acao.enviar_mesmo_assim)),
            el('span', { class: 'd' }, f.reason === 'name' ? T.aviso.fora_nome : T.aviso.fora_conta(f.files.toLocaleString('pt-BR'))))))
          : el('p', { class: 'vazio' }, C.fora_lista_vazia)),
      el('div', { class: 'grupo' }, el('h2', {}, C.sistema),
        interruptor('chk-iniciar', C.iniciar_sistema, 'iniciar_sistema'),
        interruptor('chk-versao', C.avisar_versao, 'avisar_versao'),
        el('p', { class: 'ajuda' }, C.avisar_versao_ajuda)),
      el('div', { class: 'grupo' }, el('h2', {}, C.sobre),
        el('p', { class: 'ajuda' }, C.sobre_texto(r.versao || '')),
        botao(T.acao.verificar_versao, procurarVersao)),
    );
  }

  async function procurarVersao() {
    const r = await pedir('procurar_versao', null, (x) => (x && x.nova ? T.versao.achou(x.nova.version) : T.versao.em_dia));
    if (r && r.nova) desenhar(await P.estado());
  }

  // ---------------------------------------------------------------- ciclo
  function desenhar(r) {
    retrato = r;
    desenharTopo(r);
    desenharAvisos(r);
    desenharTransferencias(r);
    desenharHistorico(r);
    if (!$('painel-config').hidden && !$('painel-config').contains(document.activeElement)) desenharConfig(r);
  }

  function focarAviso(id) {
    const n = $('aviso-' + id) || (id === 'conta' && $('btn-conectar'));
    if (!n) return;
    $('painel-config').hidden = true;
    n.scrollIntoView({ block: 'center', behavior: 'smooth' });
    n.classList.remove('realce');
    void n.offsetWidth;
    n.classList.add('realce');
    n.focus({ preventScroll: true });
  }

  async function iniciar() {
    aplicarTextosFixos();
    dicas();
    menuPausa();
    desenharFiltros();
    $('btn-config').onclick = abrirConfig;
    $('btn-config-voltar').onclick = fecharConfig;
    $('btn-pasta').onclick = () => pedir('abrir_pasta');
    $('btn-drive').onclick = () => pedir('abrir_drive');
    $('btn-conectar').onclick = () => conectar();
    $('btn-liberar').onclick = liberarPasta;
    $('btn-baixar').onclick = baixarArquivo;
    $('btn-pausa').onclick = () => {
      if (retrato && retrato.estado === 'pausado') return pedir('retomar', {}, T.pausa.retomado_toast);
      $('menu-pausa').hidden ? abrirMenu() : fecharMenu();
    };
    $('fundo-modal').addEventListener('click', (e) => e.target === $('fundo-modal') && fecharModal());
    document.addEventListener('keydown', (e) => {
      prenderFoco(e);
      if (e.key === 'Escape' && !$('menu-pausa').hidden) { fecharMenu(); $('btn-pausa').focus(); }
      else if (e.key === 'Escape' && $('fundo-modal').hidden && !$('painel-config').hidden) fecharConfig();
    });
    document.addEventListener('click', (e) => { if (!e.target.closest('.menu-wrap')) fecharMenu(); });

    P.ouvir(desenhar);
    if (P.aoErro) P.aoErro((m) => toast(m || T.erro.generico, 'erro'));
    P.aoFocar((p) => focarAviso(p && p.aviso));
    desenhar(await P.estado());
    // contagem da pausa e "há N min" andam sozinhos
    clearInterval(relogio);
    relogio = setInterval(() => retrato && desenharTopo(retrato), 15000);
  }

  window.NuvraTela = { desenhar, focarAviso, toast };
  iniciar();
})();
