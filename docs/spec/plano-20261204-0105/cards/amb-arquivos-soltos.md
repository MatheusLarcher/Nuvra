---
id: "amb-arquivos-soltos"
tipo: "ambiguidade"
titulo: "Pasta com muitos arquivos soltos: ignorar, zipar sozinho ou perguntar?"
etapa: "arquivos-soltos"
status: "aberta"
links: ["req-nunca-apagar","req-icones"]
rev: 1
---
## O que está ambíguo

O pedido: avisar quando a pasta tem muitos arquivos soltos e não fazer backup deles — ou zipar automático e subir assim.

Falta definir o que é "muitos arquivos soltos". Leitura provável: pastas de programação/sistema com milhares de arquivos pequenos (node_modules, .git, ambientes Python, caches). O Drive é lento nesse caso: cada arquivo é uma chamada separada.

Leituras:
1. **Ignorar e avisar** — a pasta fica só na máquina, marcada como fora do backup.
2. **Zipar automático** — sobe um .zip no lugar.
3. **Avisar e o usuário escolhe por pasta** — ignorar, subir mesmo assim (lento) ou compactar.

## Cards envolvidos

- [[Nunca apagar o que não está na nuvem]]
- [[Ícone de estado em cada arquivo]]

## Opinião do Manager

Leitura 3, com "ignorar" como padrão para os casos óbvios (node_modules, .git, ambientes virtuais, caches) e sem zip automático.

Contra o zip automático: quebra o espelho (na nuvem e nos outros aparelhos a pasta vira um .zip), qualquer mudança de um arquivo reenvia o zip inteiro, não dá para baixar um arquivo só, e duas máquinas mexendo geram conflito de zip inteiro. Zip só como ação explícita do usuário, e pode ficar para depois da 1ª versão.

Obrigatório em qualquer leitura: pasta fora do backup tem ícone próprio e nunca entra em "liberar espaço".
