---
id: "dec-motor-proprio"
tipo: "decisao"
titulo: "Motor próprio, sem rclone por baixo"
etapa: "base"
links: []
fonte: "https://forum.rclone.org/t/vfs-cache-pin-warm-cold-controls-per-file-prototype-patch/54313"
rev: 1
---
Avaliei usar o rclone como motor (seria o caminho mais curto: já monta o Drive e baixa sob demanda).

**Descartado**, porque o rclone de fábrica não tem "manter este arquivo na máquina" nem "liberar este arquivo agora" — existe só como proposta/patch de terceiros no fórum (out/2026). Sem isso não dá para cumprir [[Manter na máquina ou só na nuvem]], e a regra de [[Nunca apagar o que não está na nuvem]] ficaria nas mãos de um cache que o app não controla.

Consequência: o serviço de sincronização é escrito no projeto, falando direto com a API do Google Drive.
