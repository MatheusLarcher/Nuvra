package com.larchertech.nuvra

import android.content.Context
import com.google.android.gms.auth.GoogleAuthUtil
import com.google.android.gms.auth.api.identity.AuthorizationRequest
import com.google.android.gms.auth.api.identity.Identity
import com.google.android.gms.common.api.Scope
import com.google.android.gms.tasks.Tasks
import com.larchertech.nuvra.drive.SemAutorizacao
import java.io.IOException
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

/**
 * Autorização da conta Google. O Nuvra pede só `drive.file`: enxerga apenas os arquivos que ele
 * mesmo criou no Drive. O token fica com o Google Play Services; o app não grava token em disco.
 */
object Conta {
    const val ESCOPO = "https://www.googleapis.com/auth/drive.file"

    fun pedido(): AuthorizationRequest =
        AuthorizationRequest.builder().setRequestedScopes(listOf(Scope(ESCOPO))).build()
}

/** Fornece tokens em segundo plano, sem abrir tela. Se o Google pedir confirmação, lança [SemAutorizacao]. */
class Tokens(private val ctx: Context) {
    private var atual: String? = null

    fun obter(forcarNovo: Boolean): String {
        val antigo = atual
        if (forcarNovo && antigo != null) runCatching { GoogleAuthUtil.clearToken(ctx, antigo) }
        if (!forcarNovo && antigo != null) return antigo
        val r = try {
            Tasks.await(Identity.getAuthorizationClient(ctx).authorize(Conta.pedido()), 60, TimeUnit.SECONDS)
        } catch (e: ExecutionException) {
            throw IOException("Não deu para falar com o Google agora", e.cause ?: e)
        } catch (e: TimeoutException) {
            throw IOException("O Google demorou para responder", e)
        }
        if (r.hasResolution()) throw SemAutorizacao()
        return (r.accessToken ?: throw SemAutorizacao()).also { atual = it }
    }
}
