package cz.tapdrop.app.transfer

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.util.Log
import android.widget.Toast
import androidx.core.content.IntentCompat
import cz.tapdrop.app.TapApp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.util.UUID

/**
 * Příjem z nabídky „Sdílet“ (galerie, správce souborů…).
 * Oprávnění ke sdílenému souboru je jen dočasné, ale fronta může čekat na připojení i po zavření
 * aplikace, proto si soubor zkopírujeme k sobě a do fronty dáme kopii.
 */
object ShareImport {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)

    /** Kolik sdílených souborů se ještě kopíruje. */
    val pending = MutableStateFlow(0)

    /** Sdílený text (např. odkaz), který čeká na vložení do Odhozu. */
    val text = MutableStateFlow<String?>(null)

    /** Vrací cílovou obrazovku, nebo null, pokud intent není sdílení. */
    fun handle(ctx: Context, intent: Intent): String? {
        val uris = when (intent.action) {
            Intent.ACTION_SEND ->
                listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
            Intent.ACTION_SEND_MULTIPLE ->
                IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            else -> return null
        }.filter { it.scheme == ContentResolver.SCHEME_CONTENT } // file:// by mohlo mířit do soukromých dat aplikace

        if (uris.isNotEmpty()) {
            copyToQueue(ctx.applicationContext, uris)
            return "send"
        }
        val shared = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        if (!shared.isNullOrBlank()) {
            text.value = shared
            return "odhoz"
        }
        return null
    }

    private fun copyToQueue(ctx: Context, uris: List<Uri>) {
        pending.update { it + uris.size }
        scope.launch {
            var failed = 0
            for (uri in uris) {
                val copy = withContext(Dispatchers.IO) { copy(ctx, uri) }
                if (copy != null) {
                    TapApp.prefs.queue.add(Uri.fromFile(copy).toString())
                    TapApp.prefs.saveQueue()
                } else {
                    failed++
                }
                pending.update { it - 1 }
            }
            if (failed > 0) {
                Toast.makeText(ctx, "Některé sdílené soubory se nepodařilo načíst ($failed).", Toast.LENGTH_LONG).show()
            }
        }
    }

    private fun root(ctx: Context) = File(ctx.noBackupFilesDir, "shared")

    private fun copy(ctx: Context, uri: Uri): File? {
        val dir = File(root(ctx), UUID.randomUUID().toString())
        return try {
            // jméno dodává cizí aplikace – nesmí obsahovat cestu
            val name = File(FileMeta.query(ctx, uri).first).name.takeUnless { it == "" || it == "." || it == ".." } ?: "soubor"
            dir.mkdirs()
            val out = File(dir, name)
            val input = ctx.contentResolver.openInputStream(uri) ?: error("Soubor nelze otevřít")
            input.use { src -> out.outputStream().use { src.copyTo(it) } }
            out
        } catch (e: Exception) {
            Log.w("TapDrop.Share", "Kopie sdíleného souboru selhala: ${e.message}")
            dir.deleteRecursively()
            null
        }
    }

    /** Po odebrání z fronty smaže naši kopii; cizí URI (z výběru souborů) nechá být. */
    fun discard(ctx: Context, queued: String) {
        val uri = Uri.parse(queued)
        if (uri.scheme != ContentResolver.SCHEME_FILE) return
        val dir = File(uri.path ?: return).parentFile ?: return
        if (dir.parentFile == root(ctx)) dir.deleteRecursively()
    }
}
