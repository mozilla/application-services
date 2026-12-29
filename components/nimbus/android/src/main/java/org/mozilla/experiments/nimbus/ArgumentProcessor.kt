/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

package org.mozilla.experiments.nimbus

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import androidx.annotation.VisibleForTesting
import kotlinx.coroutines.runBlocking
import org.json.JSONException
import org.json.JSONObject
import java.io.File
import java.nio.file.Files
import java.nio.file.Path
import java.nio.file.StandardCopyOption

private const val NIMBUS_FLAG = "nimbus-cli"

private const val DUMP_CLIENT_KEY = "dump-client"
private const val DUMP_CLIENT_DB_KEY = "dump-client-db"
private const val EXPERIMENTS_KEY = "experiments"
private const val EVAL_JEXL_KEY = "eval-jexl"
private const val LOG_STATE_KEY = "log-state"
private const val RESET_DB_KEY = "reset-db"
private const val VERSION_KEY = "version"

private const val DATA_KEY = "data"

/**
 * This method allows QA tooling to launch the app via an adb command-line,
 * and set up experiments at or just before first run.
 */
@Suppress("UNUSED_PARAMETER")
fun NimbusInterface.initializeTooling(context: Context, intent: Intent) {
    val args = createCommandLineArgs(intent) ?: return

    if (args.resetDatabase) {
        val job = resetEnrollmentsDatabase()
        runBlocking {
            job.join()
        }
    }

    args.experiments?.let { experiments ->
        runBlocking {
            applyLocalExperiments(experiments).join()
        }
        setFetchEnabled(false)
    }

    if (args.logState) {
        dumpStateToLog()
    }

    args.evalJexl?.let { expression ->
        // Evaluate JEXL and log the result
        @Suppress("TooGenericExceptionCaught")
        val resultJson = try {
            val messagingHelper = createMessageHelper()
            messagingHelper.evalJexlDebug(expression)
        } catch (e: Exception) {
            reportJsonError("JEXL_RESULT", e)
            return
        }

        reportResult("JEXL_RESULT", resultJson)
    }

    if (args.dumpClientMode != DumpClientMode.NONE) {
        @Suppress("TooGenericExceptionCaught")
        val clientDump = try {
            dumpClient()
        } catch (e: Exception) {
            reportJsonError("CLIENT_DUMP", e)
            return
        }

        if (clientDump == null) {
            reportJsonError("CLIENT_DUMP", "Empty client dump")
            return
        }

        val jsonClientDump = JSONObject()
        jsonClientDump.put("targeting_context", clientDump.targetingContext)

        if (args.dumpClientMode == DumpClientMode.WITH_DATABASE) {
            @Suppress("TooGenericExceptionCaught")
            val externalDbPath = try {
                copyToExternalStorage(clientDump.dbPath)
            } catch (e: Exception) {
                reportJsonError("CLIENT_DUMP", "Could not copy database to external storage: ${e}")
            }

            jsonClientDump.put("db_path", externalDbPath)
        }

        reportJsonResult("CLIENT_DUMP", jsonClientDump)
    }
}

private fun copyToExternalStorage(srcPath: String): String {
    val srcPath = Path.of(srcPath)
    val destPath = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS).getAbsoluteFile().toPath()
        .resolve("data.safe.bin")

    Files.copy(srcPath, destPath, StandardCopyOption.REPLACE_EXISTING)

    return destPath.toString()
}

@Suppress("ReturnCount")
@VisibleForTesting(otherwise = VisibleForTesting.PRIVATE)
internal fun createCommandLineArgs(intent: Intent): CliArgs? {
    if (!intent.hasExtra(NIMBUS_FLAG) || intent.getIntExtra(VERSION_KEY, 0) != 1) {
        return null
    }

    // There is a quoting within quoting problem meaning apostrophes don't get sent
    // through the multiple shells properly. This steps around this issue completely.
    val experiments = intent.getStringExtra(EXPERIMENTS_KEY)
        ?.replace("&apos;", "'")

    if (!validateExperiments(experiments)) {
        return null
    }

    val evalJexl = intent.getStringExtra(EVAL_JEXL_KEY)
        ?.replace("&apos;", "'")

    val resetDatabase = intent.getBooleanExtra(RESET_DB_KEY, false)
    val logState = intent.getBooleanExtra(LOG_STATE_KEY, false)

    val dumpClient = intent.getBooleanExtra(DUMP_CLIENT_KEY, false)
    val dumpClientWithDatabase = dumpClient && intent.getBooleanExtra(DUMP_CLIENT_DB_KEY, false)

    val dumpClientMode = when {
        dumpClientWithDatabase -> DumpClientMode.WITH_DATABASE
        dumpClient -> DumpClientMode.WITHOUT_DATABASE
        else -> DumpClientMode.NONE
    }

    return CliArgs(
        resetDatabase = resetDatabase,
        experiments = experiments,
        logState = logState,
        evalJexl = evalJexl,
        dumpClientMode = dumpClientMode,
    )
}

@Suppress("ReturnCount")
private fun validateExperiments(experiments: String?): Boolean {
    if (experiments == null) {
        return true
    }

    // We do some rudimentary taint checking of the string to make sure it
    // is a JSON object with a `data` key mapping to an array.
    try {
        val jsonObject = JSONObject(experiments)
        jsonObject.optJSONArray(DATA_KEY) ?: return false
    } catch (e: JSONException) {
        return false
    }

    return true
}

enum class DumpClientMode {
    NONE,
    WITH_DATABASE,
    WITHOUT_DATABASE,
}

data class CliArgs(
    /** Whether to reset the enrollments database. */
    val resetDatabase: Boolean = false,
    /** The experiment payload (in legacy Remote Settings format) to apply. */
    val experiments: String? = null,
    /** Whether the list of currently active deliveries should be logged. */
    val logState: Boolean = false,
    /** A JEXL expression to evaluate. */
    val evalJexl: String? = null,
    /** Dump the client targeting context and database. */
    val dumpClientMode: DumpClientMode = DumpClientMode.NONE,
)

internal fun reportResult(prefix: String, value: String) {
    android.util.Log.i("NimbusTooling", "$prefix: $value")
}

internal fun reportJsonResult(prefix: String, value: JSONObject) {
    val outputJson = JSONObject()
    outputJson.put("success", true)
    outputJson.put("result", value)
    android.util.Log.i("NimbusTooling", "$prefix: $outputJson")
}

internal fun reportJsonError(prefix: String, e: Exception) {
    val errorJson = JSONObject()
    errorJson.put("success", false)
    errorJson.put("error", e.message)
    android.util.Log.e("NimbusTooling", "$prefix: $errorJson")
}

internal fun reportJsonError(prefix: String, e: String) {
    val errorJson = JSONObject()
    errorJson.put("success", false)
    errorJson.put("error", e)
    android.util.Log.e("NimbusTooling", "$prefix: $errorJson")
}
