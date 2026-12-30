package io.github.bielxdh3.telefs

import android.content.Context
import android.net.Uri
import java.io.IOException
import org.json.JSONArray
import org.json.JSONObject

private const val KEY = "sends"

/** [SendStore] in the app's preferences; the files are opened through their providers. */
class PrefSends(private val app: Context) : SendStore {
    private val prefs = app.getSharedPreferences(MainActivity.PREFS, Context.MODE_PRIVATE)

    override var resumeOnAdd: Boolean
        get() = prefs.getBoolean("resumeOnAdd", false)
        set(value) = prefs.edit().putBoolean("resumeOnAdd", value).apply()

    override fun load() = runCatching {
        val all = JSONArray(prefs.getString(KEY, "[]"))
        List(all.length()) {
            val one = all.getJSONObject(it)
            val parent = if (one.has("parent")) one.getInt("parent") else null
            SavedSend(
                one.getString("drive"),
                parent,
                one.getString("name"),
                one.getLong("size"),
                one.getString("source"),
                one.optBoolean("paused"),
                if (one.has("replaces")) one.getInt("replaces") else null,
                if (one.has("tree")) one.getString("tree") else null,
                if (one.has("path")) one.getString("path") else null,
                if (one.has("stamp")) one.getString("stamp") else null,
                if (one.has("hash")) one.getString("hash") else null,
                one.optBoolean("stopped"),
            )
        }
    }.getOrDefault(emptyList())

    override fun save(all: List<SavedSend>) {
        val list = JSONArray()
        for (send in all) {
            val one = JSONObject().put("drive", send.drive).put("name", send.name)
            list.put(one.put("parent", send.parent).put("size", send.size).put("source", send.source).put("paused", send.paused).put("replaces", send.replaces)
                .put("tree", send.tree).put("path", send.path).put("stamp", send.stamp).put("hash", send.hash).put("stopped", send.stopped))
        }
        prefs.edit().putString(KEY, list.toString()).apply()
    }

    override fun open(source: String) =
        app.contentResolver.openFileDescriptor(Uri.parse(source), "r")?.detachFd()
            ?: throw IOException("The file did not open")
}
