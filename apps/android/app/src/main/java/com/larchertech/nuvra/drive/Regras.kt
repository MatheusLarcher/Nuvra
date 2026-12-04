package com.larchertech.nuvra.drive

/** Regras puras do envio, separadas para teste sem aparelho. */
object Regras {
    /** Tamanho de cada pedaço do envio retomável; o Drive exige múltiplo de 256 KiB. */
    const val PEDACO: Int = 8 * 1024 * 1024

    /** Escapa um nome para usar entre aspas simples numa consulta `q` do Drive. */
    fun escaparConsulta(nome: String): String = nome.replace("\\", "\\\\").replace("'", "\\'")

    /**
     * Lê o cabeçalho `Range: bytes=0-N` de uma resposta 308 do envio retomável e devolve
     * quantos bytes o Drive já recebeu. Sem cabeçalho, o Drive ainda não recebeu nada.
     */
    fun bytesRecebidos(range: String?): Long {
        if (range.isNullOrBlank()) return 0L
        val fim = range.substringAfterLast('-').trim().toLongOrNull() ?: return 0L
        return fim + 1
    }

    /** Valor do cabeçalho `Content-Range` para um pedaço que começa em [inicio] e tem [n] bytes. */
    fun faixa(inicio: Long, n: Int, total: Long): String = "bytes $inicio-${inicio + n - 1}/$total"

    /** Separa "a/b/c.jpg" em pasta ("a/b") e nome ("c.jpg"). */
    fun separar(caminho: String): Pair<String, String> {
        val i = caminho.lastIndexOf('/')
        return if (i < 0) "" to caminho else caminho.substring(0, i) to caminho.substring(i + 1)
    }

    /** Arquivos e pastas ocultos (começam com ponto) ficam fora: miniaturas, lixeira do sistema e afins. */
    fun ignorar(nome: String): Boolean = nome.isEmpty() || nome.startsWith(".")
}
