---
id: "nota-riscos-linux"
tipo: "nota"
titulo: "Riscos conhecidos no Linux"
etapa: "pasta"
links: []
fonte: "https://forum.rclone.org/t/how-to-prevent-kde-dolphin-from-freezing-when-using-rclone-fuse-mounts-google-drive-onedrive-etc/53829"
rev: 1
---
- Linux não tem API de sistema para "arquivo sob demanda" como o Windows; KDE e GNOME também não. Quem faz isso usa pasta montada (FUSE) ou arquivo-atalho.
- Em pasta montada, o gerenciador de arquivos tenta gerar miniatura e calcular tamanho de pasta — isso pode **disparar download em massa** e travar o Dolphin. O onedriver (OneDrive para Linux) lista isso como problema conhecido. Precisa de defesa explícita: negar leitura de conteúdo a miniaturizador/indexador e tirar a pasta do indexador de busca.
- Máquina do usuário: Kubuntu 26.04, Plasma 6.6 (Wayland), Dolphin 25.12, fusermount3 e cargo instalados.
- Limite do Google: 750 GB de envio por dia por conta.
