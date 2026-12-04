---
id: "amb-modelo-pasta"
tipo: "ambiguidade"
titulo: "Arquivo só na nuvem aparece como arquivo normal ou como atalho?"
etapa: "pasta"
status: "aberta"
links: ["req-espelho","nota-riscos-linux"]
rev: 1
---
## O que está ambíguo

O pedido diz "vai ter lá apenas o link do arquivo". No Linux isso tem duas formas, com resultado diferente:

**A) Pasta montada (arquivo parece normal).** O arquivo aparece com nome, tamanho e ícone verdadeiros; abrir em qualquer programa baixa na hora, igual ao OneDrive no Windows. O app vê cada gravação diretamente, então sabe com certeza o que ainda não subiu. Contras: a pasta só existe com o serviço rodando; precisa de defesa contra miniaturas/indexador que disparam download em massa.

**B) Pasta comum com arquivos-atalho.** Cada arquivo só na nuvem vira um atalho pequeno (ex.: `relatorio.pdf.nuvem`); dois cliques baixam e abrem. Contras: não abre pelo "Abrir arquivo" dos programas, o nome fica diferente do real, e o app precisa vigiar uma pasta comum e adivinhar renomeações e gravações pela metade — é o tipo de sincronização em que mais acontece perda de dado.

## Cards envolvidos

- [[Pasta espelha a nuvem sem baixar tudo]]
- [[Riscos conhecidos no Linux]]

## Opinião do Manager

A) Pasta montada. É a única que entrega "igual o OneDrive", e é também a mais segura para a regra de nunca apagar o que não subiu, porque o app não precisa adivinhar o que mudou. O risco de download em massa é conhecido e tem defesa.
