package io.github.bielxdh3.telefs

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document as Columns
import java.io.IOException
import org.json.JSONArray
import org.json.JSONObject

/** [BackupStore] in the app's preferences. */
class PrefBackups(app: Context) : BackupStore {
    private val prefs = app.getSharedPreferences("backup", Context.MODE_PRIVATE)

    override var folders: List<BackupFolder>
        get() = runCatching {
            val all = JSONArray(prefs.getString("folders", "[]"))
            List(all.length()) {
                val one = all.getJSONObject(it)
                BackupFolder(one.getString("drive"), one.getString("tree"), one.getString("name"), one.optBoolean("move"))
            }
        }.getOrDefault(emptyList())
        set(value) {
            val list = JSONArray()
            for (folder in value) {
                list.put(
                    JSONObject().put("drive", folder.drive).put("tree", folder.tree).put("name", folder.name)
                        .put("move", folder.move),
                )
            }
            prefs.edit().putString("folders", list.toString()).apply()
        }

    override fun forget(drive: String) {
        super.forget(drive)
        val edit = prefs.edit()
        prefs.all.keys.filter { it.startsWith("sent\n$drive\n") }.forEach { edit.remove(it) }
        edit.apply()
    }

    private fun key(folder: BackupFolder, path: String) = "sent\n${folder.drive}\n${folder.tree}\n$path"

    override fun sent(folder: BackupFolder, path: String) = prefs.getString(key(folder, path), null)

    override fun mark(folder: BackupFolder, path: String, stamp: String) {
        prefs.edit().putString(key(folder, path), stamp).apply()
    }
}

/** The folders the person granted through the system's picker. */
class TreeFolders(private val app: Context) : PhoneFolders {
    override fun files(tree: String) = walk(tree, false).first

    override fun everything(tree: String) = walk(tree, true)

    /** With [whole], a folder inside that does not list fails the walk instead of looking empty. */
    private fun walk(tree: String, whole: Boolean): Pair<List<PhoneFile>, List<String>> {
        val root = Uri.parse(tree)
        val found = mutableListOf<PhoneFile>()
        val folders = mutableListOf<String>()
        fun list(document: String, under: String) {
            val children = DocumentsContract.buildChildDocumentsUriUsingTree(root, document)
            val wanted = arrayOf(
                Columns.COLUMN_DOCUMENT_ID,
                Columns.COLUMN_DISPLAY_NAME,
                Columns.COLUMN_MIME_TYPE,
                Columns.COLUMN_SIZE,
                Columns.COLUMN_LAST_MODIFIED,
            )
            val listing = app.contentResolver.query(children, wanted, null, null, null)
            // Nothing at all from the folder itself is not an empty folder: its card or provider is gone.
            if (listing == null && (whole || under.isEmpty())) throw IOException("The folder did not list")
            listing?.use {
                while (it.moveToNext()) {
                    val id = it.getString(0)
                    // A provider's name must not reach out of its folder on the drive.
                    val name = it.getString(1).orEmpty().replace('/', '_')
                    if (name.isBlank() || name == "." || name == "..") continue
                    if (it.getString(2) == Columns.MIME_TYPE_DIR) {
                        folders += under + name
                        list(id, "$under$name/")
                    } else {
                        val uri = DocumentsContract.buildDocumentUriUsingTree(root, id).toString()
                        found += PhoneFile(under + name, it.getLong(3), it.getLong(4), uri)
                    }
                }
            }
        }
        list(DocumentsContract.getTreeDocumentId(root), "")
        return found to folders
    }

    override fun delete(source: String) {
        DocumentsContract.deleteDocument(app.contentResolver, Uri.parse(source))
    }

    override fun open(source: String) =
        app.contentResolver.openInputStream(Uri.parse(source)) ?: throw IOException("The file did not open")
}
