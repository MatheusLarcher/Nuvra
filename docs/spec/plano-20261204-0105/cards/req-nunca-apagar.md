---
id: "req-nunca-apagar"
tipo: "requisito"
titulo: "Nunca apagar o que não está na nuvem"
etapa: "liberar-espaco"
links: []
rev: 1
---
Regra inegociável do pedido: *"nunca pode apagar arquivos que não estão na nuvem, sempre verifique antes de apagar automático"*.

A cópia local de um arquivo só pode ser apagada quando **todas** as condições valem, conferidas **na hora de apagar** (não por estado guardado):
1. O envio terminou e o Drive devolveu o arquivo.
2. Consulta ao Drive feita agora: o arquivo existe, não está na lixeira, e tamanho + checksum (md5) batem com a cópia local.
3. O arquivo local não foi alterado depois do envio (data/tamanho/checksum iguais aos do envio).
4. Ninguém está com o arquivo aberto para escrita.

Qualquer dúvida (sem internet, erro na consulta, checksum diferente, conta desconectada, sincronização pausada) = **não apaga** e registra o motivo.

Também:
- Arquivo fora do backup (pasta ignorada, envio com falha, envio pendente) **nunca** entra em "liberar espaço".
- Apagar um arquivo na pasta manda para a **lixeira do Drive** (recuperável), nunca exclusão definitiva. Premissa minha, igual ao OneDrive — confirmar.
- Arquivo apagado na nuvem que tem alteração local não enviada: a cópia local não é descartada, vai para uma área de recuperação.
