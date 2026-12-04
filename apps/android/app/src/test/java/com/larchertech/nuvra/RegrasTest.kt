package com.larchertech.nuvra

import com.larchertech.nuvra.drive.Regras
import com.larchertech.nuvra.ui.Textos
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId

class RegrasTest {
    @Test fun pedacoEMultiploDe256KiB() = assertEquals(0, Regras.PEDACO % (256 * 1024))

    @Test fun escapaAspasEBarras() {
        assertEquals("d\\'agua", Regras.escaparConsulta("d'agua"))
        assertEquals("a\\\\b", Regras.escaparConsulta("a\\b"))
    }

    @Test fun lerRangeDoEnvioRetomavel() {
        assertEquals(0L, Regras.bytesRecebidos(null))
        assertEquals(0L, Regras.bytesRecebidos(""))
        assertEquals(8_388_608L, Regras.bytesRecebidos("bytes=0-8388607"))
    }

    @Test fun faixaDoPedaco() {
        assertEquals("bytes 0-9/100", Regras.faixa(0, 10, 100))
        assertEquals("bytes 90-99/100", Regras.faixa(90, 10, 100))
    }

    @Test fun separaCaminho() {
        assertEquals("" to "a.jpg", Regras.separar("a.jpg"))
        assertEquals("x/y" to "a.jpg", Regras.separar("x/y/a.jpg"))
    }

    @Test fun ignoraOcultos() {
        assertTrue(Regras.ignorar(".thumbnails"))
        assertTrue(Regras.ignorar(".trashed-123-IMG.jpg"))
        assertFalse(Regras.ignorar("IMG_0001.jpg"))
    }

    @Test fun quandoEmPortugues() {
        val hoje = LocalDate.of(2026, 12, 4)
        fun ms(d: LocalDateTime) = d.atZone(ZoneId.systemDefault()).toInstant().toEpochMilli()
        assertEquals("hoje às 14:32", Textos.quando(ms(LocalDateTime.of(2026, 12, 4, 14, 32)), hoje))
        assertEquals("ontem às 09:05", Textos.quando(ms(LocalDateTime.of(2026, 12, 3, 9, 5)), hoje))
        assertTrue(Textos.quando(ms(LocalDateTime.of(2026, 11, 3, 10, 0)), hoje).startsWith("3 de nov"))
    }
}
