package com.larchertech.nuvra

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.BatteryManager
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.google.android.gms.auth.api.identity.AuthorizationResult
import com.google.android.gms.auth.api.identity.Identity
import com.google.android.gms.common.api.ApiException
import com.larchertech.nuvra.backup.Agenda
import com.larchertech.nuvra.backup.Progresso
import com.larchertech.nuvra.backup.Varredura
import com.larchertech.nuvra.dados.Ajustes
import com.larchertech.nuvra.dados.Banco
import com.larchertech.nuvra.dados.Situacao
import com.larchertech.nuvra.ui.BoasVindas
import com.larchertech.nuvra.ui.LocalCores
import com.larchertech.nuvra.ui.Painel
import com.larchertech.nuvra.ui.Principal
import com.larchertech.nuvra.ui.TemaNuvra
import com.larchertech.nuvra.ui.Textos
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // Só no build de desenvolvimento: tela preenchida com dados de exemplo, para capturas da loja.
        val demo = if (BuildConfig.DEBUG) intent.getStringExtra("demo") else null
        setContent { TemaNuvra { if (demo != null) Demonstracao(demo) else App() } }
    }
}

private fun carregar(ctx: Context): Painel {
    val a = Ajustes(ctx)
    val banco = Banco.de(ctx)
    val rede = ctx.getSystemService(ConnectivityManager::class.java)
    val caps = rede.getNetworkCapabilities(rede.activeNetwork)
    val bateria = ctx.getSystemService(BatteryManager::class.java)
    return Painel(
        conectado = a.conectado,
        conta = a.conta,
        pastas = banco.pastas(),
        pendentes = banco.totalPendentes(),
        situacao = a.situacao,
        detalhe = a.detalheErro,
        ultimaVerificacao = a.ultimaVerificacao,
        soWifi = a.soWifi,
        soCarregando = a.soCarregando,
        temWifi = caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) == true,
        carregando = bateria.isCharging,
        raizNome = a.raizNome,
    )
}

@Composable
private fun App() {
    val ctx = LocalContext.current
    val atividade = ctx as Activity
    val escopo = rememberCoroutineScope()
    val avisos = remember { SnackbarHostState() }
    val ajustes = remember { Ajustes(ctx) }
    var painel by remember { mutableStateOf<Painel?>(null) }
    var versao by remember { mutableIntStateOf(0) }
    var conectando by remember { mutableStateOf(false) }
    var erroLogin by remember { mutableStateOf<String?>(null) }
    val envio by Progresso.atual.collectAsStateWithLifecycle()

    fun recarregar() { versao++ }

    LaunchedEffect(versao, envio?.feitos, envio == null) {
        painel = withContext(Dispatchers.IO) { carregar(ctx) }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { recarregar() }
    DisposableEffect(Unit) {
        val ouvinte = SharedPreferences.OnSharedPreferenceChangeListener { _, _ -> recarregar() }
        ajustes.ouvir(ouvinte)
        onDispose { ajustes.parar(ouvinte) }
    }

    fun conectado(r: AuthorizationResult) {
        conectando = false
        erroLogin = null
        ajustes.conta = r.toGoogleSignInAccount()?.email ?: ajustes.conta
        ajustes.situacao = Situacao.PENDENTE
        ajustes.conectado = true
        Agenda.programar(ctx)
        Agenda.agora(ctx)
        recarregar()
    }

    val telaDoGoogle = rememberLauncherForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) { res ->
        if (res.resultCode == Activity.RESULT_OK) {
            try {
                conectado(Identity.getAuthorizationClient(atividade).getAuthorizationResultFromIntent(res.data))
            } catch (e: ApiException) {
                conectando = false
                erroLogin = Textos.loginFalhou("código ${e.statusCode}")
            }
        } else {
            conectando = false
            erroLogin = Textos.loginCancelado
        }
    }

    fun conectar() {
        conectando = true
        erroLogin = null
        Identity.getAuthorizationClient(atividade).authorize(Conta.pedido())
            .addOnSuccessListener { r ->
                val pendente = r.pendingIntent
                if (r.hasResolution() && pendente != null) {
                    telaDoGoogle.launch(IntentSenderRequest.Builder(pendente.intentSender).build())
                } else {
                    conectado(r)
                }
            }
            .addOnFailureListener { e ->
                conectando = false
                erroLogin = Textos.loginFalhou(if (e is ApiException) "código ${e.statusCode}" else "sem resposta do Google")
            }
    }

    val seletor = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        escopo.launch {
            val nova = withContext(Dispatchers.IO) {
                ctx.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                val banco = Banco.de(ctx)
                val nomes = banco.pastas().map { it.nome }.toSet()
                val base = Varredura.nome(ctx, uri)
                // Duas pastas com o mesmo nome (ex.: dois "Download") ganham destinos separados no Drive.
                val nome = generateSequence(1) { it + 1 }.map { if (it == 1) base else "$base ($it)" }.first { it !in nomes }
                banco.adicionarPasta(uri.toString(), nome)
            }
            if (nova) Agenda.agora(ctx) else avisos.showSnackbar(Textos.pastaRepetida)
            recarregar()
        }
    }

    val p = painel
    Scaffold(
        snackbarHost = { SnackbarHost(avisos) },
        containerColor = LocalCores.current.fundo,
    ) { preenchimento ->
        when {
            p == null -> Box(Modifier.fillMaxSize().background(LocalCores.current.fundo))
            !p.conectado -> BoasVindas(conectando, erroLogin) { conectar() }
            else -> Principal(
                p = p,
                envio = envio,
                conectando = conectando,
                aoFazerAgora = {
                    Agenda.agora(ctx)
                    escopo.launch { avisos.showSnackbar(Textos.naFila) }
                },
                aoReconectar = { conectar() },
                aoAdicionar = { seletor.launch(null) },
                aoTirar = { pasta ->
                    escopo.launch {
                        withContext(Dispatchers.IO) {
                            runCatching {
                                ctx.contentResolver.releasePersistableUriPermission(Uri.parse(pasta.arvore), Intent.FLAG_GRANT_READ_URI_PERMISSION)
                            }
                            Banco.de(ctx).esquecerPasta(pasta.id)
                        }
                        recarregar()
                    }
                },
                aoSoWifi = { ajustes.soWifi = it; Agenda.programar(ctx) },
                aoSoCarregando = { ajustes.soCarregando = it; Agenda.programar(ctx) },
                aoDesconectar = {
                    Agenda.desligar(ctx)
                    ajustes.conectado = false
                    ajustes.conta = null
                },
                preenchimento = preenchimento,
            )
        }
    }
}
