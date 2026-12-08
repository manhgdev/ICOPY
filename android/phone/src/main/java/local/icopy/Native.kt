package local.icopy

import android.content.Context
import android.net.wifi.WifiManager
import org.json.JSONObject

internal object Native {
    init { System.loadLibrary("icopy") }

    private var multicast: WifiManager.MulticastLock? = null

    @JvmStatic private external fun call(path: String, command: String, args: String): String

    @Synchronized
    private fun enableDiscovery(context: Context) {
        if (multicast != null) return
        val wifi = context.applicationContext.getSystemService(WifiManager::class.java) ?: return
        multicast = wifi.createMulticastLock("ICOPY discovery").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    fun request(context: Context, command: String, args: JSONObject = JSONObject()): Any? {
        enableDiscovery(context)
        val result = JSONObject(call(context.noBackupFilesDir.absolutePath, command, args.toString()))
        check(!result.has("error")) { result.optString("error") }
        return result.opt("value").takeUnless { it == JSONObject.NULL }
    }
}
