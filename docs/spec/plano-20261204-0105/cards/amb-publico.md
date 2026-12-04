---
id: "amb-publico"
tipo: "ambiguidade"
titulo: "O app é só para você ou para distribuir a outras pessoas?"
etapa: "conta-google"
status: "aberta"
links: ["req-conta"]
rev: 1
---
## O que está ambíguo

Sincronizar o Drive inteiro exige o acesso total ao Drive, que o Google classifica como "restrito".

- **Só uso próprio (e poucos conhecidos):** dá para usar sem verificação. Aparece a tela "O Google não verificou este app" uma vez no login, e o projeto tem teto de 100 usuários para a vida toda. O projeto precisa estar publicado como "em produção" — em modo de teste o acesso expira a cada 7 dias e o app desconectaria toda semana.
- **Distribuir como produto:** precisa passar pela verificação de escopo restrito do Google (estimativa oficial de ~6 semanas, sem garantia) e por avaliação de segurança, que pode ter custo com avaliador. Exige site, política de privacidade e domínio verificado.

Não existe atalho: conta de serviço não serve para Drive pessoal, e o acesso limitado ("só arquivos que o app criou") não enxerga os arquivos que já estão na nuvem.

Fonte: https://support.google.com/cloud/answer/13463817

## Cards envolvidos

- [[Conectar no drive do usuário (Google primeiro)]]

## Opinião do Manager

Começar como uso próprio, com projeto Google isolado e publicado "em produção" sem verificação, e deixar a verificação para quando o app estiver pronto e valendo a pena distribuir. O código não muda entre os dois caminhos; muda só a papelada. Aceitar conscientemente a tela "não verificado" nessa fase.
