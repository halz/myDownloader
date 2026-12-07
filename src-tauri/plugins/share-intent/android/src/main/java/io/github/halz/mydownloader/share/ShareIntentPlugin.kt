package io.github.halz.mydownloader.share

import android.app.Activity
import android.content.Intent
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

/**
 * The share menu of Android: text sent to myDownloader (`ACTION_SEND`,
 * `text/plain`) is pushed to the Rust side of the plugin, which delivers it to
 * the webview as the `share:received` event.
 *
 * Two ways in:
 *  - the share started the app (cold start): the launch intent of the
 *    activity, read when the plugin is created;
 *  - the app was running (the activity is `singleTask`): `onNewIntent`.
 *
 * The Rust side registers a listener for the `share` event when it starts.
 * A share that arrives before that waits here.
 */
@TauriPlugin
class ShareIntentPlugin(activity: Activity) : Plugin(activity) {
    private val lock = Any()
    private val waiting = ArrayList<String>()

    init {
        take(activity.intent, launch = true)
    }

    override fun onNewIntent(intent: Intent) {
        take(intent, launch = false)
    }

    /** The Rust side subscribes; whatever came earlier goes out now. */
    @Command
    override fun registerListener(invoke: Invoke) {
        super.registerListener(invoke)
        flush()
    }

    private fun take(intent: Intent?, launch: Boolean) {
        if (intent == null || intent.action != Intent.ACTION_SEND) return
        // Reopened from the recent-apps list: the old share is not new.
        if (launch && (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) return
        if (intent.type?.startsWith("text/") != true) return
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()?.trim()
        // Once only, even when the same intent object is seen again.
        intent.removeExtra(Intent.EXTRA_TEXT)
        if (text.isNullOrEmpty()) return
        synchronized(lock) { waiting.add(text) }
        flush()
    }

    private fun flush() {
        val texts = synchronized(lock) {
            if (waiting.isEmpty() || !hasListener(EVENT)) return
            val copy = ArrayList(waiting)
            waiting.clear()
            copy
        }
        for (t in texts) {
            val payload = JSObject()
            payload.put("text", t)
            trigger(EVENT, payload)
        }
    }

    private companion object {
        const val EVENT = "share"
    }
}
