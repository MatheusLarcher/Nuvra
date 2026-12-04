package com.larchertech.nuvra.dados

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper

/** Pasta do celular escolhida para backup. */
data class Pasta(
    val id: Long,
    val arvore: String,
    val nome: String,
    val driveId: String?,
    val problema: String?,
    val total: Int,
    val enviados: Int,
    val ultimoEnvio: Long?,
)

/** Arquivo conhecido de uma pasta. `enviado` só fica verdadeiro depois que o Drive confirma tamanho e MD5. */
data class Arquivo(
    val id: Long,
    val pasta: Long,
    val caminho: String,
    val doc: String,
    val tamanho: Long,
    val alterado: Long,
    val driveId: String?,
    val sessao: String?,
    val sessaoTamanho: Long?,
    val sessaoAlterado: Long?,
)

/**
 * Registro local do que já foi enviado. Serve só para não reenviar: apagar uma linha daqui
 * nunca apaga nada no celular nem no Drive.
 */
class Banco private constructor(ctx: Context) : SQLiteOpenHelper(ctx, "nuvra.db", null, 1) {

    companion object {
        @Volatile private var unico: Banco? = null
        fun de(ctx: Context): Banco =
            unico ?: synchronized(this) { unico ?: Banco(ctx.applicationContext).also { unico = it } }
    }

    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL(
            """CREATE TABLE pastas(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                arvore TEXT NOT NULL UNIQUE,
                nome TEXT NOT NULL,
                drive_id TEXT,
                problema TEXT,
                criada INTEGER NOT NULL)"""
        )
        db.execSQL(
            """CREATE TABLE arquivos(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                pasta INTEGER NOT NULL,
                caminho TEXT NOT NULL,
                doc TEXT NOT NULL,
                tamanho INTEGER NOT NULL,
                alterado INTEGER NOT NULL,
                drive_id TEXT,
                enviado INTEGER NOT NULL DEFAULT 0,
                enviado_em INTEGER,
                sessao TEXT,
                sessao_tamanho INTEGER,
                sessao_alterado INTEGER,
                UNIQUE(pasta, caminho))"""
        )
        db.execSQL("CREATE INDEX arquivos_pendentes ON arquivos(pasta, enviado)")
        db.execSQL(
            """CREATE TABLE subpastas(
                pasta INTEGER NOT NULL,
                caminho TEXT NOT NULL,
                drive_id TEXT NOT NULL,
                PRIMARY KEY(pasta, caminho))"""
        )
    }

    override fun onUpgrade(db: SQLiteDatabase, antiga: Int, nova: Int) = Unit

    fun pastas(): List<Pasta> = readableDatabase.rawQuery(
        """SELECT p.id, p.arvore, p.nome, p.drive_id, p.problema,
                  COUNT(a.id), COALESCE(SUM(a.enviado), 0), MAX(a.enviado_em)
           FROM pastas p LEFT JOIN arquivos a ON a.pasta = p.id
           GROUP BY p.id ORDER BY p.criada""",
        null,
    ).use { c ->
        buildList {
            while (c.moveToNext()) add(
                Pasta(
                    id = c.getLong(0),
                    arvore = c.getString(1),
                    nome = c.getString(2),
                    driveId = c.getString(3),
                    problema = c.getString(4),
                    total = c.getInt(5),
                    enviados = c.getInt(6),
                    ultimoEnvio = if (c.isNull(7)) null else c.getLong(7),
                )
            )
        }
    }

    /** Devolve falso se a pasta já estava no backup. */
    fun adicionarPasta(arvore: String, nome: String): Boolean {
        val v = ContentValues().apply {
            put("arvore", arvore)
            put("nome", nome)
            put("criada", System.currentTimeMillis())
        }
        return writableDatabase.insertWithOnConflict("pastas", null, v, SQLiteDatabase.CONFLICT_IGNORE) != -1L
    }

    /** Tira a pasta do backup. Só esquece o registro: nada é apagado no celular nem no Drive. */
    fun esquecerPasta(id: Long) {
        writableDatabase.transaction {
            delete("arquivos", "pasta = ?", arrayOf(id.toString()))
            delete("subpastas", "pasta = ?", arrayOf(id.toString()))
            delete("pastas", "id = ?", arrayOf(id.toString()))
        }
    }

    fun definirDrivePasta(id: Long, driveId: String?) {
        writableDatabase.update("pastas", ContentValues().apply { put("drive_id", driveId) }, "id = ?", arrayOf(id.toString()))
    }

    fun definirProblema(id: Long, problema: String?) {
        writableDatabase.update("pastas", ContentValues().apply { put("problema", problema) }, "id = ?", arrayOf(id.toString()))
    }

    /** O Drive perdeu a pasta de destino (foi para a lixeira): tudo dela volta para a fila de envio. */
    fun reenviarTudo(pasta: Long) {
        writableDatabase.transaction {
            execSQL(
                "UPDATE arquivos SET enviado = 0, drive_id = NULL, sessao = NULL WHERE pasta = ?",
                arrayOf(pasta),
            )
            delete("subpastas", "pasta = ?", arrayOf(pasta.toString()))
        }
    }

    /** Anota um arquivo encontrado na varredura. Se mudou desde o último envio, volta para a fila. */
    fun registrarVistos(pasta: Long, vistos: List<Visto>) {
        writableDatabase.transaction {
            for (v in vistos) {
                val novo = ContentValues().apply {
                    put("pasta", pasta)
                    put("caminho", v.caminho)
                    put("doc", v.doc)
                    put("tamanho", v.tamanho)
                    put("alterado", v.alterado)
                }
                if (insertWithOnConflict("arquivos", null, novo, SQLiteDatabase.CONFLICT_IGNORE) == -1L) {
                    execSQL(
                        """UPDATE arquivos SET doc = ?, tamanho = ?, alterado = ?, enviado = 0, sessao = NULL
                           WHERE pasta = ? AND caminho = ? AND (tamanho != ? OR alterado != ?)""",
                        arrayOf(v.doc, v.tamanho, v.alterado, pasta, v.caminho, v.tamanho, v.alterado),
                    )
                }
            }
        }
    }

    fun pendentes(pasta: Long): List<Arquivo> = readableDatabase.rawQuery(
        """SELECT id, pasta, caminho, doc, tamanho, alterado, drive_id, sessao, sessao_tamanho, sessao_alterado
           FROM arquivos WHERE pasta = ? AND enviado = 0 ORDER BY alterado DESC""",
        arrayOf(pasta.toString()),
    ).use { c ->
        buildList {
            while (c.moveToNext()) add(
                Arquivo(
                    id = c.getLong(0),
                    pasta = c.getLong(1),
                    caminho = c.getString(2),
                    doc = c.getString(3),
                    tamanho = c.getLong(4),
                    alterado = c.getLong(5),
                    driveId = c.getString(6),
                    sessao = c.getString(7),
                    sessaoTamanho = if (c.isNull(8)) null else c.getLong(8),
                    sessaoAlterado = if (c.isNull(9)) null else c.getLong(9),
                )
            )
        }
    }

    fun totalPendentes(): Int =
        readableDatabase.rawQuery("SELECT COUNT(*) FROM arquivos WHERE enviado = 0", null).use { c ->
            if (c.moveToFirst()) c.getInt(0) else 0
        }

    fun guardarSessao(arquivo: Arquivo, url: String?) {
        writableDatabase.update(
            "arquivos",
            ContentValues().apply {
                put("sessao", url)
                put("sessao_tamanho", arquivo.tamanho)
                put("sessao_alterado", arquivo.alterado)
            },
            "id = ?",
            arrayOf(arquivo.id.toString()),
        )
    }

    fun guardarDriveId(id: Long, driveId: String?) {
        writableDatabase.update("arquivos", ContentValues().apply { put("drive_id", driveId); putNull("sessao") }, "id = ?", arrayOf(id.toString()))
    }

    /** Só chamado depois que o Drive confirmou tamanho e MD5 iguais aos do celular. */
    fun marcarEnviado(arquivo: Arquivo, driveId: String) {
        writableDatabase.execSQL(
            """UPDATE arquivos SET drive_id = ?, enviado = 1, enviado_em = ?, sessao = NULL
               WHERE id = ? AND tamanho = ? AND alterado = ?""",
            arrayOf(driveId, System.currentTimeMillis(), arquivo.id, arquivo.tamanho, arquivo.alterado),
        )
    }

    /** O arquivo sumiu do celular antes de ser enviado: some só da fila. */
    fun esquecerArquivo(id: Long) {
        writableDatabase.delete("arquivos", "id = ?", arrayOf(id.toString()))
    }

    fun subpasta(pasta: Long, caminho: String): String? = readableDatabase.rawQuery(
        "SELECT drive_id FROM subpastas WHERE pasta = ? AND caminho = ?",
        arrayOf(pasta.toString(), caminho),
    ).use { c -> if (c.moveToFirst()) c.getString(0) else null }

    fun guardarSubpasta(pasta: Long, caminho: String, driveId: String) {
        writableDatabase.insertWithOnConflict(
            "subpastas",
            null,
            ContentValues().apply {
                put("pasta", pasta)
                put("caminho", caminho)
                put("drive_id", driveId)
            },
            SQLiteDatabase.CONFLICT_REPLACE,
        )
    }

    private inline fun SQLiteDatabase.transaction(bloco: SQLiteDatabase.() -> Unit) {
        beginTransaction()
        try {
            bloco()
            setTransactionSuccessful()
        } finally {
            endTransaction()
        }
    }
}

/** Arquivo encontrado na varredura de uma pasta do celular. */
data class Visto(val caminho: String, val doc: String, val tamanho: Long, val alterado: Long)
