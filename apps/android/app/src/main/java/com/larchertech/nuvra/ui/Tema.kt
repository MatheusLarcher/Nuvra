package com.larchertech.nuvra.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import com.larchertech.nuvra.R

/** Mesmas cores do app do Linux (apps/desktop/ui/styles.css). */
@Immutable
data class Cores(
    val fundo: Color,
    val superficie: Color,
    val elevada: Color,
    val linha: Color,
    val texto: Color,
    val suave: Color,
    val emDia: Color,
    val sinc: Color,
    val pausa: Color,
    val erro: Color,
)

private val escuras = Cores(
    fundo = Color(0xFF11151D), superficie = Color(0xFF181E29), elevada = Color(0xFF1F2735),
    linha = Color(0xFF2A3345), texto = Color(0xFFE6EAF2), suave = Color(0xFF95A0B6),
    emDia = Color(0xFF57CFA0), sinc = Color(0xFF8CB6FF), pausa = Color(0xFFF0B54A), erro = Color(0xFFFF7468),
)

private val claras = Cores(
    fundo = Color(0xFFF4F6FA), superficie = Color(0xFFFFFFFF), elevada = Color(0xFFEDF0F6),
    linha = Color(0xFFD7DCE6), texto = Color(0xFF172033), suave = Color(0xFF5B667C),
    emDia = Color(0xFF137A55), sinc = Color(0xFF2A5FC0), pausa = Color(0xFF9A6300), erro = Color(0xFFC4372B),
)

val LocalCores = staticCompositionLocalOf { escuras }

val Plex = FontFamily(
    Font(R.font.plex_sans, FontWeight.Normal),
    Font(R.font.plex_sans_semibold, FontWeight.SemiBold),
)
val PlexCondensada = FontFamily(Font(R.font.plex_condensed_semibold, FontWeight.SemiBold))
val PlexMono = FontFamily(Font(R.font.plex_mono, FontWeight.Normal))

@Composable
fun TemaNuvra(conteudo: @Composable () -> Unit) {
    val escuro = isSystemInDarkTheme()
    val c = if (escuro) escuras else claras
    val esquema = if (escuro) darkColorScheme(
        primary = c.sinc, onPrimary = c.fundo, background = c.fundo, onBackground = c.texto,
        surface = c.superficie, onSurface = c.texto, surfaceVariant = c.elevada, onSurfaceVariant = c.suave,
        outline = c.linha, error = c.erro,
    ) else lightColorScheme(
        primary = c.sinc, onPrimary = Color.White, background = c.fundo, onBackground = c.texto,
        surface = c.superficie, onSurface = c.texto, surfaceVariant = c.elevada, onSurfaceVariant = c.suave,
        outline = c.linha, error = c.erro,
    )
    val base = TextStyle(fontFamily = Plex, color = c.texto)
    val tipos = Typography(
        displaySmall = base.copy(fontFamily = PlexCondensada, fontWeight = FontWeight.SemiBold, fontSize = 34.sp, lineHeight = 38.sp),
        titleLarge = base.copy(fontWeight = FontWeight.SemiBold, fontSize = 22.sp, lineHeight = 28.sp),
        titleMedium = base.copy(fontWeight = FontWeight.SemiBold, fontSize = 16.sp, lineHeight = 22.sp),
        bodyLarge = base.copy(fontSize = 16.sp, lineHeight = 24.sp),
        bodyMedium = base.copy(fontSize = 14.sp, lineHeight = 20.sp),
        labelLarge = base.copy(fontWeight = FontWeight.SemiBold, fontSize = 15.sp),
        labelMedium = base.copy(fontFamily = PlexMono, fontSize = 12.sp, letterSpacing = 0.6.sp),
    )
    CompositionLocalProvider(LocalCores provides c) {
        MaterialTheme(colorScheme = esquema, typography = tipos, content = conteudo)
    }
}
