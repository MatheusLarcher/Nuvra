package com.larchertech.nuvra.backup

import android.content.Context
import android.net.Uri
import android.os.Build
import android.provider.Settings
import com.larchertech.nuvra.Tokens
import com.larchertech.nuvra.dados.Ajustes
import com.larchertech.nuvra.dados.Arquivo
import com.larchertech.nuvra.dados.Banco
import com.larchertech.nuvra.dados.Pasta
import com.larchertech.nuvra.dados.Situacao
import com.larchertech.nuvra.drive.Drive
import com.larchertech.nuvra.drive.ErroDrive
import com.larchertech.nuvra.drive.Regras
import com.larchertech.nuvra.drive.Remoto
import com.larchertech.nuvra.drive.SemAutorizacao
import com.larchertech.nuvra.drive.SessaoExpirada
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.io.FileNotFoundException
import java.io.IOException
import java.io.InputStream
import java.security.MessageDigest

/** Envio em andamento, para a tela acompanhar. */
data class Envio(val feitos: Int, val total: Int, val nome: String, val fracao: Float)

object Progresso {
    internal val fluxo = MutableStateFlow<Envio?>(null)
    val atual: StateFlow<Envio?> = fluxo
}

/** O sistema pediu para parar (perdeu o Wi-Fi, saiu do carregador, prazo da rodada). */
class Interrompido : IOException("Envio interrompido; continua na próxima rodada")

/** Como a rodada terminou. */
enum class Fim { PRONTO, CONTINUAR, TENTAR_DEPOIS }

/**
 * Uma rodada de backup: lê as pastas escolhidas, envia o que é novo ou mudou e confere cada
 * arquivo no Drive (tamanho e MD5) antes de marcá-lo como enviado.
 *
 * Regra do Nuvra: nada é apagado. Não existe aqui chamada que remova arquivo do celular ou do Drive.
 */
class Backup(private val ctx: Context, private val parar: () -> Boolean) {
    private val banco = Banco.de(ctx)
    private val ajustes = Ajustes(ctx)
    private val tokens = Tokens(ctx)
    private val drive = Drive { forcar -> tokens.obter(forcar) }

    fun rodar(prazo: Long): Fim {
        if (!ajustes.conectado) return Fim.PRONTO
        return try {
            val raiz = garantirRaiz()
            val pastas = banco.pastas()
            val alvos = pastas.mapNotNull { p -> prepararPasta(p, raiz)?.let { p to it } }
            val fila = alvos.flatMap { (p, id) -> banco.pendentes(p.id).map { Triple(p, id, it) } }
            var feitos = 0
            for ((pasta, destino, arquivo) in fila) {
                if (parar() || System.currentTimeMillis() > prazo) {
                    ajustes.situacao = Situacao.PENDENTE
                    return Fim.CONTINUAR
                }
                Progresso.fluxo.value = Envio(feitos, fila.size, Regras.separar(arquivo.caminho).second, 0f)
                enviar(pasta, destino, arquivo) { fracao ->
                    Progresso.fluxo.value = Envio(feitos, fila.size, Regras.separar(arquivo.caminho).second, fracao)
                }
                feitos++
            }
            ajustes.ultimaVerificacao = System.currentTimeMillis()
            ajustes.situacao = if (banco.totalPendentes() == 0) Situacao.EM_DIA else Situacao.PENDENTE
            ajustes.detalheErro = null
            Fim.PRONTO
        } catch (e: SemAutorizacao) {
            ajustes.situacao = Situacao.RECONECTAR
            Fim.PRONTO
        } catch (e: ErroDrive) {
            when {
                e.motivo == "storageQuotaExceeded" -> {
                    ajustes.situacao = Situacao.DRIVE_CHEIO
                    Fim.PRONTO
                }
                e.codigo == 429 || e.codigo >= 500 || e.motivo.contains("rateLimit", ignoreCase = true) -> {
                    ajustes.situacao = Situacao.SEM_REDE
                    Fim.TENTAR_DEPOIS
                }
                else -> {
                    ajustes.situacao = Situacao.ERRO
                    ajustes.detalheErro = "O Drive recusou o envio (${e.codigo} ${e.motivo})."
                    Fim.TENTAR_DEPOIS
                }
            }
        } catch (e: Interrompido) {
            ajustes.situacao = Situacao.PENDENTE
            Fim.CONTINUAR
        } catch (e: IOException) {
            ajustes.situacao = Situacao.SEM_REDE
            Fim.TENTAR_DEPOIS
        } finally {
            Progresso.fluxo.value = null
        }
    }

    /** Pasta "Nuvra - <nome do aparelho>" na raiz do Meu Drive. Se foi para a lixeira, cria outra e reenvia tudo. */
    private fun garantirRaiz(): String {
        val guardado = ajustes.raizId
        if (guardado != null) {
            val r = drive.consultar(guardado)
            if (r != null && !r.naLixeira) return guardado
            banco.pastas().forEach { banco.definirDrivePasta(it.id, null); banco.reenviarTudo(it.id) }
        }
        val nome = "Nuvra - ${nomeDoAparelho()}"
        val id = drive.procurar(nome, null, pasta = true)?.id ?: drive.criarPasta(nome, null)
        ajustes.raizId = id
        ajustes.raizNome = nome
        return id
    }

    /** Lê a pasta do celular e devolve o id da pasta correspondente no Drive (null se perdeu o acesso). */
    private fun prepararPasta(p: Pasta, raiz: String): String? {
        val vistos = try {
            Varredura.listar(ctx, Uri.parse(p.arvore))
        } catch (e: SecurityException) {
            banco.definirProblema(p.id, "sem_acesso")
            return null
        } catch (e: IllegalArgumentException) {
            banco.definirProblema(p.id, "sem_acesso")
            return null
        }
        if (p.problema != null) banco.definirProblema(p.id, null)
        banco.registrarVistos(p.id, vistos)

        var id = p.driveId
        if (id != null) {
            val r = drive.consultar(id)
            if (r == null || r.naLixeira) {
                banco.reenviarTudo(p.id)
                id = null
            }
        }
        if (id == null) {
            id = drive.procurar(p.nome, raiz, pasta = true)?.id ?: drive.criarPasta(p.nome, raiz)
            banco.definirDrivePasta(p.id, id)
        }
        return id
    }

    private fun enviar(pasta: Pasta, destino: String, a: Arquivo, progresso: (Float) -> Unit) {
        val (dir, nome) = Regras.separar(a.caminho)
        val pai = garantirSubpasta(pasta.id, destino, dir)
        val doc = Uri.parse(a.doc)
        val mime = ctx.contentResolver.getType(doc) ?: "application/octet-stream"

        try {
            var existente = a.driveId?.let { id -> drive.consultar(id)?.takeIf { !it.naLixeira }?.id }
            if (existente == null) {
                // Reinstalação ou registro perdido: se o arquivo já está lá igual, só anota.
                val achado = drive.procurar(nome, pai, pasta = false)
                if (achado != null) {
                    if (achado.tamanho == a.tamanho && achado.md5 != null && achado.md5 == md5(doc)) {
                        banco.marcarEnviado(a, achado.id)
                        return
                    }
                    existente = achado.id
                }
            }

            val pronto: Remoto = if (a.tamanho == 0L) {
                existente?.let { drive.consultar(it) } ?: drive.criarVazio(nome, pai, mime)
            } else {
                enviarConteudo(a, doc, nome, pai, mime, existente, progresso)
            }

            if (pronto.tamanho == a.tamanho && (a.tamanho == 0L || pronto.md5 == md5(doc))) {
                banco.marcarEnviado(a, pronto.id)
            } else {
                // O arquivo mudou durante o envio: fica na fila e vira nova versão na próxima rodada.
                banco.guardarDriveId(a.id, pronto.id)
            }
        } catch (e: FileNotFoundException) {
            banco.esquecerArquivo(a.id)
        } catch (e: SecurityException) {
            banco.definirProblema(pasta.id, "sem_acesso")
        }
    }

    private fun enviarConteudo(
        a: Arquivo, doc: Uri, nome: String, pai: String, mime: String, existente: String?, progresso: (Float) -> Unit,
    ): Remoto {
        var sessao = a.sessao?.takeIf { a.sessaoTamanho == a.tamanho && a.sessaoAlterado == a.alterado }
        var inicio = 0L
        if (sessao != null) {
            try {
                val (recebidos, pronto) = drive.situacaoSessao(sessao, a.tamanho)
                if (pronto != null) return pronto
                inicio = recebidos
            } catch (e: SessaoExpirada) {
                sessao = null
            }
        }
        if (sessao == null) {
            sessao = drive.abrirSessao(nome, pai, mime, a.tamanho, existente)
            banco.guardarSessao(a, sessao)
            inicio = 0L
        }

        val buffer = ByteArray(Regras.PEDACO)
        abrir(doc).use { entrada ->
            pular(entrada, inicio)
            var pos = inicio
            while (pos < a.tamanho) {
                if (parar()) throw Interrompido()
                val n = lerCheio(entrada, buffer, minOf(Regras.PEDACO.toLong(), a.tamanho - pos).toInt())
                if (n <= 0) throw IOException("O arquivo encolheu durante o envio")
                val pronto = drive.enviarPedaco(sessao, buffer, n, pos, a.tamanho)
                pos += n
                progresso(pos.toFloat() / a.tamanho)
                if (pronto != null) return pronto
            }
        }
        return drive.situacaoSessao(sessao, a.tamanho).second
            ?: throw IOException("O Drive não confirmou o fim do envio")
    }

    private fun garantirSubpasta(pasta: Long, destino: String, dir: String): String {
        if (dir.isEmpty()) return destino
        banco.subpasta(pasta, dir)?.let { return it }
        var pai = destino
        var caminho = ""
        for (parte in dir.split('/')) {
            caminho = if (caminho.isEmpty()) parte else "$caminho/$parte"
            pai = banco.subpasta(pasta, caminho)
                ?: (drive.procurar(parte, pai, pasta = true)?.id ?: drive.criarPasta(parte, pai))
                    .also { banco.guardarSubpasta(pasta, caminho, it) }
        }
        return pai
    }

    private fun abrir(doc: Uri): InputStream =
        ctx.contentResolver.openInputStream(doc) ?: throw FileNotFoundException(doc.toString())

    private fun md5(doc: Uri): String {
        val md = MessageDigest.getInstance("MD5")
        val buf = ByteArray(256 * 1024)
        abrir(doc).use { e ->
            while (true) {
                val n = e.read(buf)
                if (n < 0) break
                md.update(buf, 0, n)
            }
        }
        return md.digest().joinToString("") { "%02x".format(it) }
    }

    private fun pular(e: InputStream, n: Long) {
        var falta = n
        val descarte = ByteArray(64 * 1024)
        while (falta > 0) {
            val pulou = e.skip(falta)
            if (pulou > 0) { falta -= pulou; continue }
            val lido = e.read(descarte, 0, minOf(descarte.size.toLong(), falta).toInt())
            if (lido < 0) throw IOException("O arquivo encolheu durante o envio")
            falta -= lido
        }
    }

    private fun lerCheio(e: InputStream, buf: ByteArray, quer: Int): Int {
        var total = 0
        while (total < quer) {
            val n = e.read(buf, total, quer - total)
            if (n < 0) break
            total += n
        }
        return total
    }

    private fun nomeDoAparelho(): String =
        Settings.Global.getString(ctx.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() }
            ?: Build.MODEL
}
