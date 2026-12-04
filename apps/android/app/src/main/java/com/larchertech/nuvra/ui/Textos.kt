package com.larchertech.nuvra.ui

import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

/** Todos os textos da tela, no mesmo tom do app do Linux. */
object Textos {
    const val boasVindasTitulo = "Backup do celular no seu Google Drive"
    const val boasVindasTexto = "Escolha as pastas do celular. O Nuvra envia o que é novo para uma pasta própria no seu Drive e nunca apaga nada."
    const val conectar = "Conectar conta Google"
    const val conectando = "Abrindo o Google…"
    const val boasVindasRodape = "O Nuvra só enxerga os arquivos que ele mesmo envia. Eles vão direto do celular para o Google, sem passar por outro servidor."
    const val loginCancelado = "O login foi cancelado. Toque em Conectar para tentar de novo."
    fun loginFalhou(detalhe: String) = "Não deu para conectar ($detalhe). Confira a internet e tente de novo."

    const val fazerAgora = "Fazer backup agora"
    const val naFila = "Backup na fila. Começa assim que as condições abaixo forem atendidas."
    const val reconectar = "Reconectar"

    const val emDia = "Em dia"
    fun emDiaSub(quando: String) = "Tudo enviado. Última verificação $quando."
    const val enviando = "Enviando"
    fun enviandoSub(n: Int, total: Int, nome: String) = "$n de $total · $nome"
    const val aguardandoWifi = "Aguardando Wi‑Fi"
    fun aguardandoWifiSub(n: Int) = "${arquivos(n)} esperam uma rede Wi‑Fi."
    const val aguardandoCarregador = "Aguardando carregador"
    fun aguardandoCarregadorSub(n: Int) = "${arquivos(n)} esperam o celular ir para a tomada."
    const val fila = "Na fila"
    fun filaSub(n: Int) = "${arquivos(n)} para enviar. O Android começa assim que puder."
    const val primeira = "Primeira verificação"
    const val primeiraSub = "O Nuvra vai ler as pastas e começar o envio."
    const val semPasta = "Nenhuma pasta"
    const val semPastaSub = "Adicione a pasta da câmera ou de documentos para começar."
    const val reconecte = "Reconecte a conta"
    const val reconecteSub = "O Google pediu para confirmar o acesso. Nada foi enviado desde então."
    const val driveCheio = "Drive sem espaço"
    const val driveCheioSub = "Libere espaço no Google Drive. O envio continua sozinho depois."
    const val semRede = "Sem conexão"
    const val semRedeSub = "Não deu para falar com o Google. O Nuvra tenta de novo sozinho em alguns minutos."
    const val parado = "Envio parado"
    fun paradoSub(detalhe: String?) = (detalhe ?: "O Drive recusou o envio.") + " O Nuvra tenta de novo sozinho."

    const val pastas = "Pastas no backup"
    const val adicionarPasta = "Adicionar pasta"
    const val pastaRepetida = "Essa pasta já está no backup."
    fun pastaSub(enviados: Int, total: Int, ultimo: String?) =
        if (total == 0) "Ainda não verificada"
        else "$enviados de $total enviados" + (ultimo?.let { " · último envio $it" } ?: "")
    const val pastaSemAcesso = "Sem acesso. Tire a pasta do backup e adicione de novo."
    fun tirarDescricao(nome: String) = "Tirar $nome do backup"
    fun tirarTitulo(nome: String) = "Tirar “$nome” do backup?"
    const val tirarTexto = "Os arquivos continuam no celular e no Drive. O Nuvra só para de enviar o que for novo nessa pasta."
    const val tirar = "Tirar do backup"
    const val manter = "Manter"

    const val quando = "Quando enviar"
    const val soWifi = "Só no Wi‑Fi"
    const val soWifiSub = "Não usa os dados móveis."
    const val soCarregando = "Só carregando"
    const val soCarregandoSub = "Espera o celular estar na tomada."

    fun destino(nome: String) = "No Drive, tudo fica na pasta “$nome”."
    const val destinoAntes = "No Drive, tudo fica numa pasta “Nuvra” com o nome deste celular."
    const val nuncaApaga = "O Nuvra nunca apaga nada, nem no celular nem no Drive."
    fun conta(email: String) = "Conta: $email"
    const val desconectar = "Desconectar conta"
    const val desconectarTitulo = "Desconectar a conta?"
    const val desconectarTexto = "O backup para. Nada é apagado no celular nem no Drive. Para retirar o acesso do Nuvra de vez, use a página da sua Conta Google."
    const val cancelar = "Cancelar"
    const val politica = "Política de privacidade"
    const val politicaUrl = "https://nuvra.larchertech.com/privacidade.html#android"

    private fun arquivos(n: Int) = if (n == 1) "1 arquivo" else "$n arquivos"

    private val ptBR = Locale.forLanguageTag("pt-BR")
    private val hora = DateTimeFormatter.ofPattern("HH:mm", ptBR)
    private val dia = DateTimeFormatter.ofPattern("d 'de' MMM", ptBR)

    /** "hoje às 14:32", "ontem às 09:05", "3 de dez. às 10:00". */
    fun quando(ms: Long, hoje: LocalDate = LocalDate.now()): String {
        val t = Instant.ofEpochMilli(ms).atZone(ZoneId.systemDefault())
        val d = t.toLocalDate()
        val h = hora.format(t)
        return when (d) {
            hoje -> "hoje às $h"
            hoje.minusDays(1) -> "ontem às $h"
            else -> "${dia.format(t)} às $h"
        }
    }
}
