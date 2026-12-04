package com.larchertech.nuvra.backup

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.larchertech.nuvra.dados.Ajustes
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.withContext
import java.util.concurrent.TimeUnit

/** Quando o backup roda. O Android decide o momento exato dentro das condições escolhidas. */
object Agenda {
    private const val PERIODICO = "nuvra-periodico"
    private const val AGORA = "nuvra-agora"
    private const val CONTINUA = "nuvra-continua"
    const val INTERVALO_HORAS = 4L

    fun condicoes(ctx: Context): Constraints {
        val a = Ajustes(ctx)
        return Constraints.Builder()
            .setRequiredNetworkType(if (a.soWifi) NetworkType.UNMETERED else NetworkType.CONNECTED)
            .setRequiresCharging(a.soCarregando)
            .setRequiresBatteryNotLow(true)
            .build()
    }

    /** Liga (ou atualiza as condições de) o backup automático a cada [INTERVALO_HORAS] horas. */
    fun programar(ctx: Context) {
        val pedido = PeriodicWorkRequestBuilder<TrabalhoBackup>(INTERVALO_HORAS, TimeUnit.HOURS)
            .setConstraints(condicoes(ctx))
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 15, TimeUnit.MINUTES)
            .build()
        WorkManager.getInstance(ctx).enqueueUniquePeriodicWork(PERIODICO, ExistingPeriodicWorkPolicy.UPDATE, pedido)
    }

    /** "Fazer backup agora": respeita as mesmas condições (Wi-Fi, carregador). */
    fun agora(ctx: Context) {
        val pedido = OneTimeWorkRequestBuilder<TrabalhoBackup>()
            .setConstraints(condicoes(ctx))
            .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 1, TimeUnit.MINUTES)
            .build()
        WorkManager.getInstance(ctx).enqueueUniqueWork(AGORA, ExistingWorkPolicy.KEEP, pedido)
    }

    /** Uma rodada chega ao limite de tempo do Android: a próxima continua de onde parou. */
    internal fun continuar(ctx: Context) {
        val pedido = OneTimeWorkRequestBuilder<TrabalhoBackup>().setConstraints(condicoes(ctx)).build()
        WorkManager.getInstance(ctx).enqueueUniqueWork(CONTINUA, ExistingWorkPolicy.APPEND_OR_REPLACE, pedido)
    }

    fun desligar(ctx: Context) {
        val wm = WorkManager.getInstance(ctx)
        listOf(PERIODICO, AGORA, CONTINUA).forEach { wm.cancelUniqueWork(it) }
    }
}

class TrabalhoBackup(ctx: Context, params: WorkerParameters) : CoroutineWorker(ctx, params) {

    companion object {
        /** Uma rodada por vez, mesmo que o periódico e o "agora" coincidam. */
        private val trava = Mutex()

        /** O Android dá até 10 minutos por rodada; para antes e agenda a continuação. */
        private const val PRAZO_MS = 8 * 60 * 1000L
    }

    override suspend fun doWork(): Result {
        if (!trava.tryLock()) return Result.success()
        return try {
            val prazo = System.currentTimeMillis() + PRAZO_MS
            val fim = withContext(Dispatchers.IO) { Backup(applicationContext) { isStopped }.rodar(prazo) }
            when (fim) {
                Fim.PRONTO -> Result.success()
                Fim.CONTINUAR -> {
                    if (!isStopped) Agenda.continuar(applicationContext)
                    Result.success()
                }
                Fim.TENTAR_DEPOIS -> if (runAttemptCount < 5) Result.retry() else Result.success()
            }
        } finally {
            trava.unlock()
        }
    }
}
