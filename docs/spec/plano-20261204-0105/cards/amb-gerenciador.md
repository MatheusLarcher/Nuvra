---
id: "amb-gerenciador"
tipo: "ambiguidade"
titulo: "Ícones e botão direito: só no Dolphin (KDE) ou em outros gerenciadores também?"
etapa: "dolphin"
status: "aberta"
links: ["req-icones","req-manter-ou-nuvem"]
rev: 1
---
## O que está ambíguo

"Exclusivo para Linux" não diz qual ambiente. Ícone ao lado do arquivo e menu do botão direito são feitos por extensão de cada gerenciador de arquivos, e cada um tem a sua: Dolphin (KDE) usa plugin compilado em C++; Nautilus (GNOME) e Nemo (Cinnamon) usam outra, em Python.

A pasta, a sincronização e o app funcionam em qualquer ambiente; o que muda é só onde aparecem os ícones e o menu.

## Cards envolvidos

- [[Ícone de estado em cada arquivo]]
- [[Manter na máquina ou só na nuvem]]

## Opinião do Manager

Só Dolphin na 1ª versão: é o que o usuário usa (Kubuntu, Dolphin 25.12) e pode ser testado de verdade. O serviço já expõe o estado dos arquivos por um canal local, então acrescentar Nautilus depois é uma extensão a mais, sem mexer no motor. Fora do Dolphin, as ações ficam disponíveis pelo app.
