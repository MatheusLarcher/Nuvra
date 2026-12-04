// node --test apps/desktop/tests  (sem dependências)
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');
globalThis.window = globalThis;
require('../ui/texts.js');
const F = require('../ui/format.js');

test('bytes em base 1024 com vírgula', () => {
  assert.strictEqual(F.bytes(0), '0 B');
  assert.strictEqual(F.bytes(1536), '1,5 KB');
  assert.strictEqual(F.bytes(6862018560), '6,4 GB');
  assert.strictEqual(F.bytes(-1), '—');
});

test('velocidade só quando medida', () => {
  assert.strictEqual(F.velocidade(null), null);
  assert.strictEqual(F.velocidade(1153433), '1,1 MB/s');
});

test('contagem da pausa arredonda para cima por minuto', () => {
  const agora = 1_000_000_000;
  assert.strictEqual(F.resta(agora + (1 * 60 + 42) * 60000, agora), '1 h 42 min');
  assert.strictEqual(F.resta(agora + 30 * 1000, agora), '1 min');
  assert.strictEqual(F.resta(agora + 8 * 3600000, agora), '8 h 00 min');
  assert.strictEqual(F.resta(agora - 5000, agora), '0 min');
});

test('histórico corta em 30 dias e filtra por tipo', () => {
  const agora = Date.UTC(2026, 11, 4, 12);
  const dia = 86400000;
  const itens = [
    { ts: agora - 31 * dia, tipo: 'enviado' },
    { ts: agora - 29 * dia, tipo: 'erro' },
    { ts: agora - 1000, tipo: 'enviado' },
  ];
  assert.deepStrictEqual(F.historico30(itens, agora, 'tudo').map((e) => e.ts), [agora - 1000, agora - 29 * dia]);
  assert.strictEqual(F.historico30(itens, agora, 'erro').length, 1);
});

test('rótulo do dia', () => {
  const agora = new Date(2026, 11, 4, 15).getTime();
  assert.strictEqual(F.diaRotulo(new Date(2026, 11, 4, 1).getTime(), agora), 'Hoje');
  assert.strictEqual(F.diaRotulo(new Date(2026, 11, 3, 23).getTime(), agora), 'Ontem');
});

test('textos sem acento quebrado (mojibake) e só no arquivo de textos', () => {
  const dir = path.join(__dirname, '..', 'ui');
  for (const f of fs.readdirSync(dir).filter((f) => /\.(js|html|css)$/.test(f))) {
    const s = fs.readFileSync(path.join(dir, f), 'utf8');
    assert.ok(!/Ã.|â€|Â /.test(s), `mojibake em ${f}`);
  }
});

test('toda chave de texto usada na tela existe', () => {
  const html = fs.readFileSync(path.join(__dirname, '..', 'ui', 'index.html'), 'utf8');
  const chaves = [...html.matchAll(/data-(?:t|dica)="([^"]+)"/g)].map((m) => m[1]);
  for (const k of chaves) {
    const v = k.split('.').reduce((o, p) => (o ? o[p] : undefined), window.TEXTOS);
    assert.ok(v !== undefined, `texto ausente: ${k}`);
  }
});
