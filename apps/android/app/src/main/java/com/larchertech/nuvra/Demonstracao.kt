package com.larchertech.nuvra

import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import com.larchertech.nuvra.backup.Envio
import com.larchertech.nuvra.dados.Pasta
import com.larchertech.nuvra.dados.Situacao
import com.larchertech.nuvra.ui.BoasVindas
import com.larchertech.nuvra.ui.LocalCores
import com.larchertech.nuvra.ui.Painel
import com.larchertech.nuvra.ui.Principal

/** Estados de exemplo usados só no build de desenvolvimento (capturas de tela da loja). */
@Composable
fun Demonstracao(qual: String) {
    val agora = System.currentTimeMillis()
    val pastas = listOf(
        Pasta(1, "", "Camera", "x", null, 1284, 1284, agora - 40 * 60_000),
        Pasta(2, "", "Documents", "y", null, 213, if (qual == "enviando") 180 else 213, agora - 3 * 3_600_000),
        Pasta(3, "", "WhatsApp Images", "z", null, 2410, if (qual == "enviando") 2371 else 2410, agora - 26 * 3_600_000),
    )
    val painel = Painel(
        conectado = true, conta = "voce@gmail.com", pastas = pastas,
        pendentes = if (qual == "enviando") 72 else 0, situacao = Situacao.EM_DIA, detalhe = null,
        ultimaVerificacao = agora - 12 * 60_000, soWifi = true, soCarregando = false,
        temWifi = true, carregando = false, raizNome = "Nuvra - Pixel 7",
    )
    val envio = if (qual == "enviando") Envio(14, 72, "IMG_20261204_181502.jpg", 0.6f) else null
    Scaffold(containerColor = LocalCores.current.fundo) { p ->
        if (qual == "inicio") BoasVindas(false, null) {}
        else Principal(painel, envio, false, {}, {}, {}, {}, {}, {}, {}, p)
    }
}
