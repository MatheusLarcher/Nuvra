package com.larchertech.nuvra.backup

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import com.larchertech.nuvra.dados.Visto
import com.larchertech.nuvra.drive.Regras

/** Lê a árvore de uma pasta escolhida pelo usuário (acesso concedido pelo seletor do Android). Só leitura. */
object Varredura {

    private val colunas = arrayOf(
        Document.COLUMN_DOCUMENT_ID,
        Document.COLUMN_DISPLAY_NAME,
        Document.COLUMN_MIME_TYPE,
        Document.COLUMN_SIZE,
        Document.COLUMN_LAST_MODIFIED,
    )

    /** Lança SecurityException se o acesso à pasta foi retirado ou a pasta deixou de existir. */
    fun listar(ctx: Context, arvore: Uri): List<Visto> {
        val saida = ArrayList<Visto>()
        val pilha = ArrayDeque<Pair<String, String>>()
        pilha.addLast(DocumentsContract.getTreeDocumentId(arvore) to "")
        while (pilha.isNotEmpty()) {
            val (docId, prefixo) = pilha.removeLast()
            val filhos = DocumentsContract.buildChildDocumentsUriUsingTree(arvore, docId)
            ctx.contentResolver.query(filhos, colunas, null, null, null)?.use { c ->
                while (c.moveToNext()) {
                    val id = c.getString(0) ?: continue
                    val nome = c.getString(1) ?: continue
                    if (Regras.ignorar(nome)) continue
                    val caminho = if (prefixo.isEmpty()) nome else "$prefixo/$nome"
                    if (c.getString(2) == Document.MIME_TYPE_DIR) {
                        pilha.addLast(id to caminho)
                    } else {
                        saida += Visto(
                            caminho = caminho,
                            doc = DocumentsContract.buildDocumentUriUsingTree(arvore, id).toString(),
                            tamanho = if (c.isNull(3)) 0L else c.getLong(3),
                            alterado = if (c.isNull(4)) 0L else c.getLong(4),
                        )
                    }
                }
            } ?: throw SecurityException("Sem acesso à pasta")
        }
        return saida
    }

    /** Nome que a pasta tem no celular, para mostrar e para criar a pasta igual no Drive. */
    fun nome(ctx: Context, arvore: Uri): String {
        val doc = DocumentsContract.buildDocumentUriUsingTree(arvore, DocumentsContract.getTreeDocumentId(arvore))
        return ctx.contentResolver.query(doc, arrayOf(Document.COLUMN_DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        } ?: arvore.lastPathSegment?.substringAfterLast(':')?.substringAfterLast('/')?.ifEmpty { null } ?: "Pasta"
    }
}
