package com.larchertech.nuvra.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.selection.toggleable
import com.larchertech.nuvra.R
import com.larchertech.nuvra.backup.Envio
import com.larchertech.nuvra.dados.Pasta
import com.larchertech.nuvra.dados.Situacao

/** Tudo que a tela principal precisa, lido de uma vez. */
data class Painel(
    val conectado: Boolean,
    val conta: String?,
    val pastas: List<Pasta>,
    val pendentes: Int,
    val situacao: Situacao,
    val detalhe: String?,
    val ultimaVerificacao: Long,
    val soWifi: Boolean,
    val soCarregando: Boolean,
    val temWifi: Boolean,
    val carregando: Boolean,
    val raizNome: String?,
)

/** O que o painel de estado mostra: título, explicação, cor e se oferece "Reconectar". */
data class Estado(val titulo: String, val sub: String, val cor: Color, val reconectar: Boolean = false, val fracao: Float? = null)

fun estadoDaTela(p: Painel, envio: Envio?, c: Cores): Estado = when {
    envio != null -> Estado(
        Textos.enviando, Textos.enviandoSub(envio.feitos + 1, envio.total, envio.nome), c.sinc,
        fracao = (envio.feitos + envio.fracao) / envio.total.coerceAtLeast(1),
    )
    p.situacao == Situacao.RECONECTAR -> Estado(Textos.reconecte, Textos.reconecteSub, c.pausa, reconectar = true)
    p.pastas.isEmpty() -> Estado(Textos.semPasta, Textos.semPastaSub, c.suave)
    p.situacao == Situacao.DRIVE_CHEIO -> Estado(Textos.driveCheio, Textos.driveCheioSub, c.erro)
    p.situacao == Situacao.ERRO -> Estado(Textos.parado, Textos.paradoSub(p.detalhe), c.erro)
    p.situacao == Situacao.SEM_REDE -> Estado(Textos.semRede, Textos.semRedeSub, c.pausa)
    p.ultimaVerificacao == 0L && p.pendentes == 0 -> Estado(Textos.primeira, Textos.primeiraSub, c.sinc)
    p.pendentes > 0 && p.soWifi && !p.temWifi -> Estado(Textos.aguardandoWifi, Textos.aguardandoWifiSub(p.pendentes), c.pausa)
    p.pendentes > 0 && p.soCarregando && !p.carregando ->
        Estado(Textos.aguardandoCarregador, Textos.aguardandoCarregadorSub(p.pendentes), c.pausa)
    p.pendentes > 0 -> Estado(Textos.fila, Textos.filaSub(p.pendentes), c.sinc)
    else -> Estado(Textos.emDia, Textos.emDiaSub(Textos.quando(p.ultimaVerificacao)), c.emDia)
}

@Composable
fun BoasVindas(conectando: Boolean, erro: String?, aoConectar: () -> Unit) {
    val c = LocalCores.current
    Column(
        Modifier.fillMaxSize().background(c.fundo).padding(horizontal = 28.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.Center,
    ) {
        Spacer(Modifier.height(96.dp))
        Image(painterResource(R.drawable.nuvra_nuvem), contentDescription = null, modifier = Modifier.size(72.dp))
        Spacer(Modifier.height(28.dp))
        Text(Textos.boasVindasTitulo, style = MaterialTheme.typography.displaySmall)
        Spacer(Modifier.height(14.dp))
        Text(Textos.boasVindasTexto, style = MaterialTheme.typography.bodyLarge, color = c.suave)
        Spacer(Modifier.height(32.dp))
        Botao(if (conectando) Textos.conectando else Textos.conectar, ocupado = conectando, onClick = aoConectar)
        if (erro != null) {
            Spacer(Modifier.height(12.dp))
            Text(erro, style = MaterialTheme.typography.bodyMedium, color = c.erro)
        }
        Spacer(Modifier.height(28.dp))
        Text(Textos.boasVindasRodape, style = MaterialTheme.typography.bodyMedium, color = c.suave)
        LinkPolitica()
        Spacer(Modifier.height(48.dp))
    }
}

@Composable
fun Principal(
    p: Painel,
    envio: Envio?,
    conectando: Boolean,
    aoFazerAgora: () -> Unit,
    aoReconectar: () -> Unit,
    aoAdicionar: () -> Unit,
    aoTirar: (Pasta) -> Unit,
    aoSoWifi: (Boolean) -> Unit,
    aoSoCarregando: (Boolean) -> Unit,
    aoDesconectar: () -> Unit,
    preenchimento: PaddingValues,
) {
    val c = LocalCores.current
    val e = estadoDaTela(p, envio, c)
    var tirando by remember { mutableStateOf<Pasta?>(null) }
    var desconectando by remember { mutableStateOf(false) }

    Column(
        Modifier.fillMaxSize().background(c.fundo).verticalScroll(rememberScrollState())
            .padding(preenchimento).padding(horizontal = 20.dp),
    ) {
        Spacer(Modifier.height(16.dp))
        Row(verticalAlignment = Alignment.CenterVertically) {
            Image(painterResource(R.drawable.nuvra_nuvem), contentDescription = null, modifier = Modifier.size(30.dp))
            Spacer(Modifier.width(10.dp))
            Text("Nuvra", style = MaterialTheme.typography.titleLarge)
        }
        Spacer(Modifier.height(20.dp))

        // Painel de estado: a faixa colorida à esquerda é a mesma linguagem do app do Linux.
        Row(
            Modifier.fillMaxWidth().height(IntrinsicSize.Min).clip(RoundedCornerShape(12.dp)).background(c.superficie)
                .border(1.dp, c.linha, RoundedCornerShape(12.dp)),
        ) {
            Box(Modifier.width(5.dp).fillMaxHeight().background(e.cor))
            Column(Modifier.padding(20.dp)) {
                Text(e.titulo, style = MaterialTheme.typography.displaySmall, color = e.cor)
                Spacer(Modifier.height(6.dp))
                Text(e.sub, style = MaterialTheme.typography.bodyMedium, color = c.texto, maxLines = 3, overflow = TextOverflow.Ellipsis)
                if (e.fracao != null) {
                    Spacer(Modifier.height(14.dp))
                    LinearProgressIndicator(
                        progress = { e.fracao.coerceIn(0f, 1f) },
                        modifier = Modifier.fillMaxWidth(),
                        color = c.sinc,
                        trackColor = c.linha,
                        drawStopIndicator = {},
                    )
                }
                if (e.reconectar) {
                    Spacer(Modifier.height(14.dp))
                    Botao(if (conectando) Textos.conectando else Textos.reconectar, ocupado = conectando, onClick = aoReconectar)
                }
            }
        }
        Spacer(Modifier.height(14.dp))
        if (!e.reconectar) {
            Botao(Textos.fazerAgora, ocupado = envio != null, habilitado = p.pastas.isNotEmpty() && envio == null, onClick = aoFazerAgora)
        }

        Secao(Textos.pastas)
        p.pastas.forEach { pasta -> LinhaPasta(pasta) { tirando = pasta } }
        Spacer(Modifier.height(8.dp))
        OutlinedButton(
            onClick = aoAdicionar,
            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
            shape = RoundedCornerShape(10.dp),
            border = androidx.compose.foundation.BorderStroke(1.dp, c.linha),
        ) {
            Icon(Icons.Filled.Add, contentDescription = null, tint = c.sinc)
            Spacer(Modifier.width(8.dp))
            Text(Textos.adicionarPasta, style = MaterialTheme.typography.labelLarge, color = c.texto)
        }

        Secao(Textos.quando)
        Chave(Textos.soWifi, Textos.soWifiSub, p.soWifi, aoSoWifi)
        Chave(Textos.soCarregando, Textos.soCarregandoSub, p.soCarregando, aoSoCarregando)

        Spacer(Modifier.height(28.dp))
        Text(p.raizNome?.let { Textos.destino(it) } ?: Textos.destinoAntes, style = MaterialTheme.typography.bodyMedium, color = c.suave)
        Spacer(Modifier.height(4.dp))
        Text(Textos.nuncaApaga, style = MaterialTheme.typography.bodyMedium, color = c.suave)
        if (p.conta != null) {
            Spacer(Modifier.height(4.dp))
            Text(Textos.conta(p.conta), style = MaterialTheme.typography.bodyMedium, color = c.suave)
        }
        TextButton(onClick = { desconectando = true }, modifier = Modifier.heightIn(min = 48.dp), contentPadding = PaddingValues(0.dp)) {
            Text(Textos.desconectar, style = MaterialTheme.typography.labelLarge, color = c.erro)
        }
        LinkPolitica()
        Spacer(Modifier.height(24.dp))
    }

    tirando?.let { pasta ->
        Confirmar(
            titulo = Textos.tirarTitulo(pasta.nome), texto = Textos.tirarTexto,
            confirmar = Textos.tirar, recusar = Textos.manter,
            aoConfirmar = { tirando = null; aoTirar(pasta) }, aoRecusar = { tirando = null },
        )
    }
    if (desconectando) {
        Confirmar(
            titulo = Textos.desconectarTitulo, texto = Textos.desconectarTexto,
            confirmar = Textos.desconectar, recusar = Textos.cancelar,
            aoConfirmar = { desconectando = false; aoDesconectar() }, aoRecusar = { desconectando = false },
        )
    }
}

@Composable
private fun LinkPolitica() {
    val abrir = LocalUriHandler.current
    TextButton(onClick = { abrir.openUri(Textos.politicaUrl) }, modifier = Modifier.heightIn(min = 48.dp), contentPadding = PaddingValues(0.dp)) {
        Text(Textos.politica, style = MaterialTheme.typography.labelLarge, color = LocalCores.current.sinc)
    }
}

@Composable
private fun Botao(texto: String, ocupado: Boolean = false, habilitado: Boolean = true, onClick: () -> Unit) {
    val c = LocalCores.current
    Button(
        onClick = onClick,
        enabled = habilitado && !ocupado,
        modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
        shape = RoundedCornerShape(10.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = c.sinc, contentColor = c.fundo,
            disabledContainerColor = c.elevada, disabledContentColor = c.suave,
        ),
    ) {
        if (ocupado) {
            CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = c.suave)
            Spacer(Modifier.width(10.dp))
        }
        Text(texto, style = MaterialTheme.typography.labelLarge, color = if (habilitado && !ocupado) c.fundo else c.suave)
    }
}

@Composable
private fun Secao(titulo: String) {
    Spacer(Modifier.height(30.dp))
    Text(titulo.uppercase(), style = MaterialTheme.typography.labelMedium, color = LocalCores.current.suave)
    Spacer(Modifier.height(10.dp))
}

@Composable
private fun LinhaPasta(p: Pasta, aoTirar: () -> Unit) {
    val c = LocalCores.current
    Row(
        Modifier.fillMaxWidth().padding(vertical = 6.dp).background(c.superficie, RoundedCornerShape(10.dp))
            .border(1.dp, c.linha, RoundedCornerShape(10.dp)).padding(start = 16.dp, top = 12.dp, bottom = 12.dp, end = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(p.nome, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Spacer(Modifier.height(2.dp))
            if (p.problema != null) {
                Text(Textos.pastaSemAcesso, style = MaterialTheme.typography.bodyMedium, color = c.erro)
            } else {
                Text(
                    Textos.pastaSub(p.enviados, p.total, p.ultimoEnvio?.let { Textos.quando(it) }),
                    style = MaterialTheme.typography.bodyMedium, color = c.suave,
                )
            }
        }
        IconButton(onClick = aoTirar, modifier = Modifier.size(48.dp)) {
            Icon(Icons.Filled.Close, contentDescription = Textos.tirarDescricao(p.nome), tint = c.suave)
        }
    }
}

@Composable
private fun Chave(titulo: String, sub: String, ligado: Boolean, aoMudar: (Boolean) -> Unit) {
    val c = LocalCores.current
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp)
            .toggleable(value = ligado, role = Role.Switch, onValueChange = aoMudar)
            .semantics { contentDescription = titulo },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
            Text(titulo, style = MaterialTheme.typography.titleMedium)
            Text(sub, style = MaterialTheme.typography.bodyMedium, color = c.suave)
        }
        Switch(
            checked = ligado, onCheckedChange = null,
            colors = SwitchDefaults.colors(
                checkedTrackColor = c.sinc, checkedThumbColor = c.fundo,
                uncheckedTrackColor = c.elevada, uncheckedThumbColor = c.suave, uncheckedBorderColor = c.linha,
            ),
        )
    }
}

@Composable
private fun Confirmar(
    titulo: String, texto: String, confirmar: String, recusar: String,
    aoConfirmar: () -> Unit, aoRecusar: () -> Unit,
) {
    val c = LocalCores.current
    AlertDialog(
        onDismissRequest = aoRecusar,
        containerColor = c.superficie,
        title = { Text(titulo, style = MaterialTheme.typography.titleLarge) },
        text = { Text(texto, style = MaterialTheme.typography.bodyLarge, color = c.suave) },
        confirmButton = { TextButton(onClick = aoConfirmar) { Text(confirmar, color = c.erro, style = MaterialTheme.typography.labelLarge) } },
        dismissButton = { TextButton(onClick = aoRecusar) { Text(recusar, color = c.texto, style = MaterialTheme.typography.labelLarge) } },
        modifier = Modifier.widthIn(max = 420.dp),
    )
}
