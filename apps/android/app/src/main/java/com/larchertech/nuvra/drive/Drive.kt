package com.larchertech.nuvra.drive

import org.json.JSONObject
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder

/** Arquivo como o Drive o descreve. */
data class Remoto(val id: String, val tamanho: Long?, val md5: String?, val naLixeira: Boolean = false)

open class ErroDrive(val codigo: Int, val motivo: String) : IOException("Drive respondeu $codigo ($motivo)")
class SemAutorizacao : IOException("A conta precisa ser conectada de novo")
class SessaoExpirada : IOException("A sessão de envio expirou")

/**
 * Cliente mínimo da API do Drive v3. Só cria pastas, procura pelo nome, envia e confere arquivos.
 * Não existe aqui nenhuma chamada que apague ou mande para a lixeira.
 */
class Drive(private val token: (forcarNovo: Boolean) -> String) {

    private val api = "https://www.googleapis.com/drive/v3/files"
    private val envio = "https://www.googleapis.com/upload/drive/v3/files"
    private val campos = "id,size,md5Checksum,trashed"

    /** Procura um item pelo nome dentro de [pai] (null = raiz do Meu Drive). Ignora o que está na lixeira. */
    fun procurar(nome: String, pai: String?, pasta: Boolean): Remoto? {
        val q = buildString {
            append("name = '").append(Regras.escaparConsulta(nome)).append("' and trashed = false")
            append(" and '").append(pai ?: "root").append("' in parents")
            if (pasta) append(" and mimeType = 'application/vnd.google-apps.folder'")
            else append(" and mimeType != 'application/vnd.google-apps.folder'")
        }
        val url = "$api?q=${cod(q)}&spaces=drive&pageSize=1&fields=${cod("files($campos)")}"
        val json = pedir("GET", url, null)
        val lista = json.optJSONArray("files") ?: return null
        return if (lista.length() == 0) null else remoto(lista.getJSONObject(0))
    }

    /** Dados atuais de um item, ou null se ele não existe mais (ou não é visível para o app). */
    fun consultar(id: String): Remoto? = try {
        remoto(pedir("GET", "$api/$id?fields=${cod(campos)}", null))
    } catch (e: ErroDrive) {
        if (e.codigo == 404) null else throw e
    }

    fun criarPasta(nome: String, pai: String?): String {
        val corpo = JSONObject().put("name", nome).put("mimeType", "application/vnd.google-apps.folder")
        if (pai != null) corpo.put("parents", org.json.JSONArray().put(pai))
        return pedir("POST", "$api?fields=id", corpo).getString("id")
    }

    /** Cria um arquivo vazio (o envio retomável não serve para zero bytes). */
    fun criarVazio(nome: String, pai: String, mime: String): Remoto {
        val corpo = JSONObject().put("name", nome).put("mimeType", mime).put("parents", org.json.JSONArray().put(pai))
        return remoto(pedir("POST", "$api?fields=${cod(campos)}", corpo))
    }

    /**
     * Abre uma sessão de envio retomável. Com [existente], o conteúdo vira uma nova versão desse
     * arquivo (o Drive guarda as versões anteriores); sem ele, cria um arquivo novo em [pai].
     */
    fun abrirSessao(nome: String, pai: String, mime: String, tamanho: Long, existente: String?): String {
        val url = if (existente == null) "$envio?uploadType=resumable&fields=${cod(campos)}"
        else "$envio/$existente?uploadType=resumable&fields=${cod(campos)}"
        val corpo = if (existente == null)
            JSONObject().put("name", nome).put("parents", org.json.JSONArray().put(pai))
        else JSONObject()
        return comToken { tok ->
            val c = abrir(url, "POST", tok)
            if (existente != null) c.setRequestProperty("X-HTTP-Method-Override", "PATCH")
            c.setRequestProperty("X-Upload-Content-Type", mime)
            c.setRequestProperty("X-Upload-Content-Length", tamanho.toString())
            escreverJson(c, corpo)
            try {
                val codigo = c.responseCode
                if (codigo !in 200..299) throw erro(c, codigo)
                c.getHeaderField("Location") ?: throw IOException("O Drive não devolveu a sessão de envio")
            } finally {
                c.disconnect()
            }
        }
    }

    /** Pergunta ao Drive quanto da sessão já chegou. Devolve o arquivo pronto se o envio já terminou. */
    fun situacaoSessao(sessao: String, tamanho: Long): Pair<Long, Remoto?> {
        val c = URL(sessao).openConnection() as HttpURLConnection
        c.requestMethod = "PUT"
        c.doOutput = true
        c.connectTimeout = 30_000
        c.readTimeout = 60_000
        c.setRequestProperty("Content-Range", "bytes */$tamanho")
        c.setFixedLengthStreamingMode(0)
        try {
            c.outputStream.close()
            return when (val codigo = c.responseCode) {
                308 -> Regras.bytesRecebidos(c.getHeaderField("Range")) to null
                200, 201 -> tamanho to remoto(JSONObject(c.inputStream.bufferedReader().readText()))
                404, 410 -> throw SessaoExpirada()
                else -> throw erro(c, codigo)
            }
        } finally {
            c.disconnect()
        }
    }

    /** Envia um pedaço. Devolve o arquivo pronto quando era o último. */
    fun enviarPedaco(sessao: String, dados: ByteArray, n: Int, inicio: Long, total: Long): Remoto? {
        val c = URL(sessao).openConnection() as HttpURLConnection
        c.requestMethod = "PUT"
        c.doOutput = true
        c.connectTimeout = 30_000
        c.readTimeout = 120_000
        c.setRequestProperty("Content-Range", Regras.faixa(inicio, n, total))
        c.setFixedLengthStreamingMode(n)
        try {
            c.outputStream.use { it.write(dados, 0, n) }
            return when (val codigo = c.responseCode) {
                308 -> null
                200, 201 -> remoto(JSONObject(c.inputStream.bufferedReader().readText()))
                404, 410 -> throw SessaoExpirada()
                else -> throw erro(c, codigo)
            }
        } finally {
            c.disconnect()
        }
    }

    private fun pedir(metodo: String, url: String, corpo: JSONObject?): JSONObject = comToken { tok ->
        val c = abrir(url, metodo, tok)
        if (corpo != null) escreverJson(c, corpo)
        try {
            val codigo = c.responseCode
            if (codigo !in 200..299) throw erro(c, codigo)
            JSONObject(c.inputStream.bufferedReader().readText())
        } finally {
            c.disconnect()
        }
    }

    /** Repete uma vez com token novo se o Google recusar o atual. */
    private fun <T> comToken(bloco: (String) -> T): T = try {
        bloco(token(false))
    } catch (e: ErroDrive) {
        if (e.codigo == 401) bloco(token(true)) else throw e
    }

    private fun abrir(url: String, metodo: String, tok: String): HttpURLConnection =
        (URL(url).openConnection() as HttpURLConnection).apply {
            requestMethod = metodo
            connectTimeout = 30_000
            readTimeout = 60_000
            setRequestProperty("Authorization", "Bearer $tok")
        }

    private fun escreverJson(c: HttpURLConnection, corpo: JSONObject) {
        val bytes = corpo.toString().toByteArray()
        c.doOutput = true
        c.setRequestProperty("Content-Type", "application/json; charset=UTF-8")
        c.setFixedLengthStreamingMode(bytes.size)
        c.outputStream.use { it.write(bytes) }
    }

    private fun erro(c: HttpURLConnection, codigo: Int): ErroDrive {
        val texto = runCatching { c.errorStream?.bufferedReader()?.readText() }.getOrNull().orEmpty()
        val motivo = runCatching {
            JSONObject(texto).getJSONObject("error").getJSONArray("errors").getJSONObject(0).getString("reason")
        }.getOrDefault("")
        return ErroDrive(codigo, motivo)
    }

    private fun remoto(j: JSONObject) = Remoto(
        id = j.getString("id"),
        tamanho = j.optString("size").toLongOrNull(),
        md5 = j.optString("md5Checksum").ifEmpty { null },
        naLixeira = j.optBoolean("trashed", false),
    )

    private fun cod(s: String) = URLEncoder.encode(s, "UTF-8")
}
