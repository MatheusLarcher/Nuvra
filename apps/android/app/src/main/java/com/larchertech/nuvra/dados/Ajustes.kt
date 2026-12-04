package com.larchertech.nuvra.dados

import android.content.Context
import android.content.SharedPreferences
import androidx.core.content.edit

/** Situação da última rodada de backup, mostrada na tela. */
enum class Situacao { EM_DIA, PENDENTE, RECONECTAR, DRIVE_CHEIO, SEM_REDE, ERRO }

/** Ajustes e estado leve do app. Nenhum token fica aqui: quem guarda a autorização é o Google Play Services. */
class Ajustes(ctx: Context) {
    private val p: SharedPreferences = ctx.applicationContext.getSharedPreferences("nuvra", Context.MODE_PRIVATE)

    var conectado: Boolean
        get() = p.getBoolean("conectado", false)
        set(v) = p.edit { putBoolean("conectado", v) }

    var conta: String?
        get() = p.getString("conta", null)
        set(v) = p.edit { putString("conta", v) }

    var soWifi: Boolean
        get() = p.getBoolean("so_wifi", true)
        set(v) = p.edit { putBoolean("so_wifi", v) }

    var soCarregando: Boolean
        get() = p.getBoolean("so_carregando", false)
        set(v) = p.edit { putBoolean("so_carregando", v) }

    var raizId: String?
        get() = p.getString("raiz_id", null)
        set(v) = p.edit { putString("raiz_id", v) }

    var raizNome: String?
        get() = p.getString("raiz_nome", null)
        set(v) = p.edit { putString("raiz_nome", v) }

    var ultimaVerificacao: Long
        get() = p.getLong("ultima_verificacao", 0L)
        set(v) = p.edit { putLong("ultima_verificacao", v) }

    var situacao: Situacao
        get() = runCatching { Situacao.valueOf(p.getString("situacao", null) ?: "") }.getOrDefault(Situacao.PENDENTE)
        set(v) = p.edit { putString("situacao", v.name) }

    var detalheErro: String?
        get() = p.getString("detalhe_erro", null)
        set(v) = p.edit { putString("detalhe_erro", v) }

    fun ouvir(ouvinte: SharedPreferences.OnSharedPreferenceChangeListener) = p.registerOnSharedPreferenceChangeListener(ouvinte)
    fun parar(ouvinte: SharedPreferences.OnSharedPreferenceChangeListener) = p.unregisterOnSharedPreferenceChangeListener(ouvinte)
}
