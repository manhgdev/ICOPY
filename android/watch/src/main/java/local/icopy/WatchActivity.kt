package local.icopy

import android.app.Activity
import android.app.AlertDialog
import android.graphics.BitmapFactory
import android.os.Bundle
import android.widget.Button
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import com.google.android.gms.wearable.DataClient
import com.google.android.gms.wearable.DataEvent
import com.google.android.gms.wearable.DataEventBuffer
import com.google.android.gms.wearable.DataItem
import com.google.android.gms.wearable.DataMapItem
import com.google.android.gms.wearable.MessageClient
import com.google.android.gms.wearable.MessageEvent
import com.google.android.gms.wearable.Wearable
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

class WatchActivity : Activity(), DataClient.OnDataChangedListener, MessageClient.OnMessageReceivedListener {
    private lateinit var preview: TextView
    private lateinit var status: TextView
    private lateinit var image: ImageView
    private var source: String? = null
    private var offer: String? = null
    private var peers = emptyArray<String>()
    private var pending: String? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val body = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(28, 16, 28, 16)
        }
        preview = TextView(this).apply { text = getString(R.string.watch_no_content) }
        status = TextView(this)
        image = ImageView(this).apply { adjustViewBounds = true; maxHeight = 160 }
        body.addView(preview)
        body.addView(image)
        body.addView(Button(this).apply {
            text = getString(R.string.watch_forward)
            setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_send, 0, 0, 0)
            compoundDrawablePadding = 12
            setOnClickListener { forward() }
        })
        body.addView(status)
        setContentView(ScrollView(this).apply { addView(body) })
    }

    override fun onStart() {
        super.onStart()
        Wearable.getDataClient(this).addListener(this)
        Wearable.getMessageClient(this).addListener(this)
        Wearable.getDataClient(this).dataItems.addOnSuccessListener { items ->
            try { items.forEach { update(it) } } finally { items.release() }
        }
    }

    override fun onStop() {
        Wearable.getDataClient(this).removeListener(this)
        Wearable.getMessageClient(this).removeListener(this)
        super.onStop()
    }

    override fun onDataChanged(events: DataEventBuffer) {
        events.filter { it.type == DataEvent.TYPE_CHANGED }.forEach { update(it.dataItem) }
    }

    private fun update(item: DataItem) {
        if (item.uri.path != "/icopy/preview") return
        val data = DataMapItem.fromDataItem(item).dataMap
        val id = data.getString("id") ?: return
        source = item.uri.host
        offer = id
        val list = JSONArray(data.getString("peers", "[]"))
        peers = Array(list.length()) { list.getString(it) }
        preview.text = data.getString("text") ?: getString(R.string.watch_image)
        image.setImageDrawable(null)
        data.getAsset("image")?.let { asset ->
            Wearable.getDataClient(this).getFdForAsset(asset).addOnSuccessListener { result ->
                val bitmap = result.inputStream?.use { BitmapFactory.decodeStream(it) }
                if (offer == id) image.setImageBitmap(bitmap)
            }
        }
    }

    private fun forward() {
        val node = source ?: return
        val id = offer ?: return
        val destinations = peers
        if (destinations.isEmpty()) {
            status.text = getString(R.string.watch_no_paired_devices)
            return
        }
        AlertDialog.Builder(this).setTitle(getString(R.string.watch_choose_device))
            .setItems(destinations.map { it.take(12) }.toTypedArray()) { _, index ->
                val request = UUID.randomUUID().toString()
                pending = request
                val payload = JSONObject().put("id", id).put("peer", destinations[index]).put("request", request)
                status.text = getString(R.string.watch_forwarding)
                Wearable.getMessageClient(this).sendMessage(node, "/icopy/forward", payload.toString().encodeToByteArray())
                    .addOnFailureListener { if (pending == request) { pending = null; status.text = getString(R.string.watch_phone_disconnected) } }
                status.postDelayed({
                    if (pending == request) {
                        pending = null
                        status.text = getString(R.string.watch_no_confirmation)
                    }
                }, 20_000)
            }.show()
    }

    override fun onMessageReceived(message: MessageEvent) {
        if (message.path != "/icopy/result" || message.sourceNodeId != source) return
        val reply = runCatching { JSONObject(message.data.decodeToString()) }.getOrNull() ?: return
        runOnUiThread {
            if (reply.optString("request") == pending) {
                pending = null
                status.text = if (reply.optBoolean("ok")) getString(R.string.watch_forwarded) else getString(R.string.watch_forward_failed)
            }
        }
    }
}
