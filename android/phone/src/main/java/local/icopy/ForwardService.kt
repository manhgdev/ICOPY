package local.icopy

import com.google.android.gms.wearable.MessageEvent
import com.google.android.gms.wearable.Wearable
import com.google.android.gms.wearable.WearableListenerService
import org.json.JSONObject

class ForwardService : WearableListenerService() {
    override fun onMessageReceived(event: MessageEvent) {
        if (event.path != "/icopy/forward" || event.data.size > 4096) return
        val request = runCatching { JSONObject(event.data.decodeToString()) }.getOrNull() ?: return
        val result = runCatching { Native.request(this, "forward", request) }
        val reply = JSONObject().put("request", request.optString("request"))
            .put("ok", result.isSuccess)
        Wearable.getMessageClient(this).sendMessage(
            event.sourceNodeId, "/icopy/result", reply.toString().encodeToByteArray()
        )
    }
}
