package local.icopy

import android.app.Activity
import android.app.AlertDialog
import android.app.Dialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.util.Base64
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.core.content.FileProvider
import androidx.core.content.IntentCompat
import com.google.android.gms.wearable.Asset
import com.google.android.gms.wearable.PutDataMapRequest
import com.google.android.gms.wearable.Wearable
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Locale
import java.util.concurrent.Executors

class PhoneActivity : Activity() {
    companion object {
        private const val PREFS_NAME = "icopy_prefs"
        private const val KEY_LANG = "lang"
        private const val MAX_HISTORY = 20
    }

    private data class HistoryEntry(
        val id: String,
        val kind: String,
        val direction: String,
        val preview: String,
        val fullText: String?,
        val imageBytes: ByteArray? = null,
        val thumbnail: Bitmap? = null,
    )

    private val worker = Executors.newSingleThreadExecutor()
    private val handler = Handler(Looper.getMainLooper())
    private lateinit var status: TextView
    private lateinit var preview: TextView
    private lateinit var image: ImageView
    private lateinit var historyContainer: LinearLayout
    private lateinit var historyScroll: ScrollView
    private lateinit var peerCountView: TextView
    private var latest: JSONObject? = null
    private var latestImageBytes: ByteArray? = null
    private var watchSnapshot: String? = null
    private var lastSyncedText: String? = null
    private var polling = false
    private var initializedClipboard = false
    private val history = mutableListOf<HistoryEntry>()
    private val resetStatusRunnable = Runnable {
        if (!isFinishing && !isDestroyed && ::status.isInitialized) {
            status.text = defaultStatusText()
        }
    }

    private fun defaultStatusText(): String =
        if (isVietnamese()) "● Đang sẵn sàng đồng bộ" else "● Ready to sync"

    private fun setTransientStatus(msg: String, toast: Boolean = false) {
        handler.removeCallbacks(resetStatusRunnable)
        status.text = msg
        if (toast) Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
        handler.postDelayed(resetStatusRunnable, 3000)
    }

    private fun currentClipboardKey(): String? {
        val clip = getSystemService(ClipboardManager::class.java)?.primaryClip ?: return null
        if (clip.itemCount == 0) return null
        val item = clip.getItemAt(0)
        val uri = item.uri
        if (uri != null && (contentResolver.getType(uri)?.startsWith("image/") == true)) {
            return "uri:$uri"
        }
        val text = item.coerceToText(this)?.toString()?.trim().orEmpty()
        return text.ifEmpty { null }
    }

    private val clipListener = ClipboardManager.OnPrimaryClipChangedListener {
        syncClipboardToPeers(force = false)
    }

    override fun attachBaseContext(newBase: Context) {
        val prefs = newBase.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val lang = prefs.getString(KEY_LANG, null)
        if (lang.isNullOrBlank()) {
            super.attachBaseContext(newBase)
            return
        }
        val locale = Locale.forLanguageTag(lang)
        val config = Configuration(newBase.resources.configuration)
        config.setLocale(locale)
        super.attachBaseContext(newBase.createConfigurationContext(config))
    }

    private val refresh = object : Runnable {
        override fun run() {
            if (polling) return
            polling = true
            val known = latest?.optString("id").orEmpty()
            worker.execute {
                val result = runCatching {
                    val offer = Native.request(this@PhoneActivity, "latest", JSONObject().put("known", known)) as? JSONObject
                    publishPreview()
                    offer
                }
                runOnUiThread {
                    polling = false
                    if (!isFinishing && !isDestroyed) {
                        result.onSuccess { it?.let(::showOffer) }.onFailure { status.text = it.message }
                        handler.postDelayed(this, 1000)
                    }
                }
            }
        }
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

    private fun roundedBg(color: Int, radiusDp: Int, strokeColor: Int? = null): GradientDrawable =
        GradientDrawable().apply {
            setColor(color)
            cornerRadius = dp(radiusDp).toFloat()
            if (strokeColor != null) setStroke(dp(1), strokeColor)
        }

    private fun gradientBg(start: Int, end: Int, radiusDp: Int): GradientDrawable =
        GradientDrawable(GradientDrawable.Orientation.TL_BR, intArrayOf(start, end)).apply {
            cornerRadius = dp(radiusDp).toFloat()
        }

    private fun cardBg(): GradientDrawable =
        roundedBg(Color.WHITE, 22, Color.parseColor("#E6ECF5"))

    private fun pillButton(
        label: String,
        bg: GradientDrawable,
        textColor: Int,
        iconRes: Int = 0,
        action: () -> Unit,
    ): LinearLayout =
        LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            background = bg
            isClickable = true
            isFocusable = true
            setPadding(dp(14), dp(11), dp(14), dp(11))
            minimumHeight = dp(46)
            if (iconRes != 0) {
                addView(ImageView(this@PhoneActivity).apply {
                    setImageResource(iconRes)
                    layoutParams = LinearLayout.LayoutParams(dp(17), dp(17)).apply { marginEnd = dp(7) }
                })
            }
            addView(TextView(this@PhoneActivity).apply {
                text = label
                textSize = 14f
                typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                setTextColor(textColor)
            })
            setOnClickListener { action() }
        }

    private fun chipView(label: String, bgColor: Int, textColor: Int, iconRes: Int): TextView =
        TextView(this).apply {
            text = label
            textSize = 12f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(textColor)
            gravity = Gravity.CENTER_VERTICAL
            background = roundedBg(bgColor, 99)
            setCompoundDrawablesRelativeWithIntrinsicBounds(iconRes, 0, 0, 0)
            compoundDrawablePadding = dp(5)
            setPadding(dp(11), dp(6), dp(12), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                marginStart = dp(3)
                marginEnd = dp(3)
            }
        }

    private fun isVietnamese(): Boolean =
        resources.configuration.locales[0].language.equals("vi", ignoreCase = true)

    private fun isWideScreen(): Boolean =
        resources.configuration.screenWidthDp >= 600

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        window.statusBarColor = Color.parseColor("#F4F8FC")
        window.navigationBarColor = Color.parseColor("#F4F8FC")
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility =
            View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR
        val wide = isWideScreen()
        val fontBoost = if (wide) 1.15f else 1.0f

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F4F8FC"))
            val padH = if (wide) dp(32) else dp(18)
            val padV = if (wide) dp(24) else dp(16)
            setPadding(padH, padV, padH, dp(24))
        }

        // Top bar: Real vector link icon + ICOPY + Language pill
        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(16) }
        }
        val logoBadge = ImageView(this).apply {
            setImageResource(R.drawable.ic_launcher_foreground)
            scaleType = ImageView.ScaleType.CENTER_CROP
            background = gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 14)
            clipToOutline = true
            elevation = dp(4).toFloat()
            layoutParams = LinearLayout.LayoutParams(dp(46), dp(46)).apply { marginEnd = dp(11) }
        }
        val titleText = TextView(this).apply {
            text = getString(R.string.app_name)
            textSize = 22f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#0F172A"))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        val langBtn = pillButton(
            if (isVietnamese()) "VI · EN" else "EN · VI",
            roundedBg(Color.WHITE, 99, Color.parseColor("#DDE5F0")),
            Color.parseColor("#334155"),
            R.drawable.ic_btn_globe
        ) { chooseLanguage() }.apply {
            elevation = dp(1).toFloat()
            minimumHeight = dp(36)
            setPadding(dp(12), dp(6), dp(12), dp(6))
        }
        topBar.addView(logoBadge)
        topBar.addView(titleText)
        topBar.addView(langBtn)
        root.addView(topBar)

        // Hero headline (auto-scales larger on Tablet/Landscape)
        val headline = TextView(this).apply {
            text = if (isVietnamese()) "Copy ở đây. Dán ở kia." else "Copy here. Paste there."
            textSize = 26f * fontBoost
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#0F172A"))
            gravity = Gravity.CENTER
        }
        val subtitle = TextView(this).apply {
            text = "iPhone · iPad · Mac ↔ Windows ↔ Linux ↔ Android ↔ Wear OS"
            textSize = 12.5f * fontBoost
            setTextColor(Color.parseColor("#64748B"))
            gravity = Gravity.CENTER
            setPadding(0, dp(5), 0, dp(14))
        }
        root.addView(headline)
        root.addView(subtitle)

        // Live status pill (compact centered pill)
        val statusWrap = LinearLayout(this).apply {
            gravity = Gravity.CENTER
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(16) }
        }
        status = TextView(this).apply {
            text = if (isVietnamese()) "● Đang sẵn sàng đồng bộ" else "● Ready to sync"
            textSize = 12.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#047857"))
            gravity = Gravity.CENTER
            background = roundedBg(Color.parseColor("#ECFDF5"), 99, Color.parseColor("#A7F3D0"))
            setPadding(dp(16), dp(7), dp(16), dp(7))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
        statusWrap.addView(status)
        root.addView(statusWrap)

        // Main Clipboard Card
        val clipCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = cardBg()
            elevation = dp(2).toFloat()
            setPadding(dp(16), dp(16), dp(16), dp(16))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(14) }
        }
        val clipTitle = TextView(this).apply {
            text = if (isVietnamese()) "CLIPBOARD GẦN NHẤT" else "LATEST CLIPBOARD"
            textSize = 11f
            letterSpacing = 0.06f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#64748B"))
            setPadding(0, 0, 0, dp(8))
        }
        preview = TextView(this).apply {
            text = getString(R.string.android_no_content)
            textSize = 14.5f
            setTextColor(Color.parseColor("#334155"))
            background = roundedBg(Color.parseColor("#F1F5F9"), 14)
            setPadding(dp(14), dp(13), dp(14), dp(13))
        }
        image = ImageView(this).apply {
            adjustViewBounds = true
            maxHeight = dp(200)
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(10) }
            setOnClickListener {
                latestImageBytes?.let { bytes -> showZoomedImage(bytes) }
            }
        }
        val actionRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(12) }
        }
        val copyBtn = pillButton(
            getString(R.string.android_copy),
            roundedBg(Color.parseColor("#F1F5F9"), 13),
            Color.parseColor("#0F172A"),
            R.drawable.ic_btn_copy
        ) { useOffer(false) }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                .apply { marginEnd = dp(8) }
        }
        val openBtn = pillButton(
            if (isVietnamese()) "Mở / Chia sẻ" else "Open / Share",
            gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#3B82F6"), 13),
            Color.WHITE,
            R.drawable.ic_btn_share
        ) { useOffer(true) }.apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        actionRow.addView(copyBtn)
        actionRow.addView(openBtn)

        val pushBtn = pillButton(
            getString(R.string.android_send_clipboard),
            gradientBg(Color.parseColor("#0EA5E9"), Color.parseColor("#10B981"), 13),
            Color.WHITE,
            R.drawable.ic_btn_send
        ) { syncClipboardToPeers(force = true) }.apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(9) }
        }

        clipCard.addView(clipTitle)
        clipCard.addView(preview)
        clipCard.addView(image)
        clipCard.addView(actionRow)
        clipCard.addView(pushBtn)

        // Recent History Card (with per-item delete ×)
        val histCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = cardBg()
            elevation = dp(2).toFloat()
            setPadding(dp(16), dp(15), dp(16), dp(15))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(14) }
        }
        val histHeader = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(8) }
        }
        val histTitle = TextView(this).apply {
            text = if (isVietnamese()) "LỊCH SỬ GẦN ĐÂY" else "RECENT HISTORY"
            textSize = 11.5f * fontBoost
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#64748B"))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        val clearAllBtn = TextView(this).apply {
            text = if (isVietnamese()) "Xóa hết" else "Clear all"
            textSize = 12f * fontBoost
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#2563EB"))
            gravity = Gravity.CENTER_VERTICAL
            setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_trash, 0, 0, 0)
            compoundDrawablePadding = dp(4)
            setPadding(dp(6), dp(4), dp(6), dp(4))
            setOnClickListener {
                history.clear()
                renderHistory()
            }
        }
        histHeader.addView(histTitle)
        histHeader.addView(clearAllBtn)
        historyContainer = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        historyScroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = true
            isScrollbarFadingEnabled = false
            scrollBarStyle = View.SCROLLBARS_INSIDE_OVERLAY
            setPadding(0, 0, dp(4), 0)
            setOnTouchListener { v, _ ->
                v.parent?.requestDisallowInterceptTouchEvent(true)
                false
            }
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
            addView(historyContainer)
        }
        histCard.addView(histHeader)
        histCard.addView(historyScroll)
        renderHistory()

        // Responsive container: 2 columns on Tablet/Landscape, 1 column on Phone
        if (wide) {
            val columns = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(12) }
            }
            clipCard.layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1.05f)
                .apply { marginEnd = dp(14) }
            histCard.layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            columns.addView(clipCard)
            columns.addView(histCard)
            root.addView(columns)
        } else {
            root.addView(clipCard)
            root.addView(histCard)
        }

        // Outer vertical container: scrollable content on top + pinned footer at bottom
        val page = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F4F8FC"))
        }
        val scroll = ScrollView(this).apply {
            setBackgroundColor(Color.parseColor("#F4F8FC"))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
            addView(root)
        }
        page.addView(scroll)

        // Pinned bottom bar: 3 pastel chips + thin divider + "Đã ghép N thiết bị LAN | Cài đặt & Kết nối"
        val bottomWrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F4F8FC"))
            val padH = if (wide) dp(32) else dp(18)
            setPadding(padH, dp(8), padH, dp(14))
        }
        val chipsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(12) }
        }
        chipsRow.addView(chipView(if (isVietnamese()) "Văn bản (3 MiB)" else "Text (3 MiB)", Color.parseColor("#EFF6FF"), Color.parseColor("#1D4ED8"), R.drawable.ic_chip_text))
        chipsRow.addView(chipView(if (isVietnamese()) "Liên kết" else "Links", Color.parseColor("#ECFDF5"), Color.parseColor("#047857"), R.drawable.ic_chip_link))
        chipsRow.addView(chipView(if (isVietnamese()) "Ảnh Full HD" else "Full HD", Color.parseColor("#EFF6FF"), Color.parseColor("#1D4ED8"), R.drawable.ic_chip_image))
        bottomWrap.addView(chipsRow)

        bottomWrap.addView(View(this).apply {
            setBackgroundColor(Color.parseColor("#E2E8F0"))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                dp(1)
            ).apply { bottomMargin = dp(10) }
        })

        val footerRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
        peerCountView = TextView(this).apply {
            text = if (isVietnamese()) "Chưa ghép thiết bị LAN" else "No LAN devices paired"
            textSize = 13f
            setTextColor(Color.parseColor("#64748B"))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        val settingsBtn = TextView(this).apply {
            text = if (isVietnamese()) "Cài đặt & Kết nối" else "Settings & Devices"
            textSize = 13.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#2563EB"))
            gravity = Gravity.CENTER_VERTICAL
            setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_settings, 0, 0, 0)
            compoundDrawablePadding = dp(5)
            setPadding(dp(8), dp(6), dp(4), dp(6))
            setOnClickListener { openSettingsDialog() }
        }
        footerRow.addView(peerCountView)
        footerRow.addView(settingsBtn)
        bottomWrap.addView(footerRow)
        page.addView(bottomWrap)

        setContentView(page)
        getSystemService(ClipboardManager::class.java)?.addPrimaryClipChangedListener(clipListener)
        refreshPeerCount()
        if (state == null) handleShare(intent)
    }

    private fun recordHistory(
        id: String,
        kind: String,
        direction: String,
        previewText: String,
        fullText: String?,
        imageBytes: ByteArray? = null,
        thumbnail: Bitmap? = null,
    ) {
        if (history.firstOrNull()?.id == id) return
        if (imageBytes == null && history.firstOrNull()?.preview == previewText && history.firstOrNull()?.kind == kind) return
        history.add(0, HistoryEntry(id, kind, direction, previewText, fullText, imageBytes, thumbnail))
        while (history.size > MAX_HISTORY) history.removeAt(history.lastIndex)
        renderHistory()
    }

    private fun showZoomedImage(bytes: ByteArray) {
        val dims = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, dims)
        val opts = BitmapFactory.Options().apply {
            inSampleSize = maxOf(1, maxOf(dims.outWidth, dims.outHeight) / 1600)
        }
        val bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts) ?: return
        val dialog = Dialog(this, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setBackgroundColor(Color.parseColor("#E60F172A"))
            setPadding(dp(12), dp(24), dp(12), dp(24))
            setOnClickListener { dialog.dismiss() }
        }
        val fullView = ImageView(this).apply {
            setImageBitmap(bmp)
            scaleType = ImageView.ScaleType.FIT_CENTER
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
            setOnClickListener { dialog.dismiss() }
        }
        val hint = TextView(this).apply {
            text = if (isVietnamese()) "Chạm bất kỳ đâu để đóng" else "Tap anywhere to close"
            textSize = 13f
            setTextColor(Color.parseColor("#CBD5E1"))
            gravity = Gravity.CENTER
            setPadding(0, dp(12), 0, dp(4))
        }
        container.addView(fullView)
        container.addView(hint)
        dialog.setContentView(container)
        dialog.show()
    }

    private fun copyImageBytesToClipboard(id: String, bytes: ByteArray) {
        runCatching {
            val extension = when (BitmapFactory.Options().apply {
                inJustDecodeBounds = true
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size, this)
            }.outMimeType) {
                "image/jpeg" -> "jpg"
                "image/webp" -> "webp"
                else -> "png"
            }
            val directory = File(cacheDir, "shared").apply { mkdirs() }
            val safeId = id.replace(Regex("[^a-zA-Z0-9_-]"), "_")
            val file = File(directory, "$safeId.$extension").apply { writeBytes(bytes) }
            val uri = FileProvider.getUriForFile(this, "local.icopy.images", file)
            lastSyncedText = "uri:$uri"
            getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(ClipData.newUri(contentResolver, "ICOPY", uri))
            setTransientStatus(getString(R.string.android_done), toast = true)
        }.onFailure { status.text = it.message }
    }

    private fun renderHistory() {
        historyContainer.removeAllViews()
        val maxH = if (isWideScreen()) dp(320) else dp(220)
        historyScroll.layoutParams = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            if (history.size >= 4) maxH else LinearLayout.LayoutParams.WRAP_CONTENT
        )
        if (history.isEmpty()) {
            historyContainer.addView(TextView(this).apply {
                text = if (isVietnamese()) "Chưa có lịch sử copy nào" else "No clipboard history yet"
                textSize = 13f
                setTextColor(Color.parseColor("#94A3B8"))
            })
            return
        }
        history.forEach { entry ->
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                background = roundedBg(Color.parseColor("#F1F5F9"), 12)
                setPadding(dp(10), dp(8), dp(8), dp(8))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(6) }
            }
            if (entry.thumbnail != null) {
                row.addView(ImageView(this).apply {
                    setImageBitmap(entry.thumbnail)
                    scaleType = ImageView.ScaleType.CENTER_CROP
                    background = roundedBg(Color.WHITE, 8, Color.parseColor("#E2E8F0"))
                    clipToOutline = true
                    layoutParams = LinearLayout.LayoutParams(dp(44), dp(44)).apply { marginEnd = dp(10) }
                    setOnClickListener {
                        entry.imageBytes?.let { bytes -> showZoomedImage(bytes) }
                    }
                })
            }
            val textCol = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            }
            val meta = TextView(this).apply {
                val arrow = if (entry.direction == "in") "↓" else "↑"
                text = "$arrow ${entry.kind.uppercase()}"
                textSize = 10.5f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(Color.parseColor("#64748B"))
            }
            val snippet = TextView(this).apply {
                text = entry.preview
                textSize = 13f
                setTextColor(Color.parseColor("#0F172A"))
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
            }
            textCol.addView(meta)
            textCol.addView(snippet)
            row.addView(textCol)

            if (entry.fullText != null || entry.imageBytes != null) {
                row.addView(TextView(this).apply {
                    text = getString(R.string.android_copy)
                    textSize = 12f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#2563EB"))
                    background = roundedBg(Color.WHITE, 8)
                    setPadding(dp(8), dp(5), dp(8), dp(5))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { marginStart = dp(6) }
                    setOnClickListener {
                        if (entry.imageBytes != null) {
                            copyImageBytesToClipboard(entry.id, entry.imageBytes)
                        } else if (entry.fullText != null) {
                            lastSyncedText = entry.fullText
                            getSystemService(ClipboardManager::class.java)
                                .setPrimaryClip(ClipData.newPlainText("ICOPY", entry.fullText))
                            setTransientStatus(getString(R.string.android_done), toast = true)
                        }
                    }
                })
            }
            row.addView(TextView(this).apply {
                text = "×"
                textSize = 17f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(Color.parseColor("#94A3B8"))
                setPadding(dp(10), dp(4), dp(8), dp(4))
                setOnClickListener {
                    history.removeAll { it.id == entry.id }
                    renderHistory()
                }
            })
            historyContainer.addView(row)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleShare(intent)
    }

    private fun refreshPeerCount() {
        worker.execute {
            val count = runCatching { (Native.request(this, "peers") as JSONArray).length() }.getOrDefault(0)
            runOnUiThread {
                if (!isFinishing && !isDestroyed && ::peerCountView.isInitialized) {
                    peerCountView.text = if (count == 0) {
                        if (isVietnamese()) "Chưa ghép thiết bị LAN" else "No LAN devices paired"
                    } else {
                        if (isVietnamese()) "Đã ghép $count thiết bị LAN" else "$count LAN device(s) paired"
                    }
                }
            }
        }
    }

    private fun styledModal(
        title: String,
        onDismiss: (() -> Unit)? = null,
        build: (LinearLayout, Dialog) -> Unit,
    ): Dialog {
        val dialog = Dialog(this)
        dialog.requestWindowFeature(android.view.Window.FEATURE_NO_TITLE)
        val card = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg(Color.WHITE, 24, Color.parseColor("#E6ECF5"))
            setPadding(dp(20), dp(18), dp(20), dp(20))
            elevation = dp(10).toFloat()
        }
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(14) }
        }
        header.addView(TextView(this).apply {
            text = title
            textSize = 18f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#0F172A"))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        })
        header.addView(TextView(this).apply {
            text = "×"
            textSize = 20f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#64748B"))
            gravity = Gravity.CENTER
            background = roundedBg(Color.parseColor("#F1F5F9"), 99)
            layoutParams = LinearLayout.LayoutParams(dp(34), dp(34))
            setOnClickListener { dialog.dismiss() }
        })
        card.addView(header)
        build(card, dialog)

        val outer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(16))
            addView(card)
        }
        dialog.setContentView(outer)
        dialog.window?.apply {
            setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Color.TRANSPARENT))
            setLayout(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
            setGravity(Gravity.CENTER)
        }
        if (onDismiss != null) dialog.setOnDismissListener { onDismiss() }
        dialog.show()
        return dialog
    }

    private fun settingsRow(
        title: String,
        subtitle: String,
        iconRes: Int,
        badgeBg: Int,
        titleColor: Int = Color.parseColor("#0F172A"),
        onClick: () -> Unit,
    ): LinearLayout =
        LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedBg(Color.parseColor("#F8FAFC"), 16, Color.parseColor("#E6ECF5"))
            setPadding(dp(12), dp(12), dp(14), dp(12))
            isClickable = true
            isFocusable = true
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(10) }

            val iconBox = LinearLayout(this@PhoneActivity).apply {
                gravity = Gravity.CENTER
                background = roundedBg(badgeBg, 12)
                layoutParams = LinearLayout.LayoutParams(dp(40), dp(40)).apply { marginEnd = dp(12) }
                addView(ImageView(this@PhoneActivity).apply {
                    setImageResource(iconRes)
                    layoutParams = LinearLayout.LayoutParams(dp(20), dp(20))
                })
            }
            val textCol = LinearLayout(this@PhoneActivity).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            }
            textCol.addView(TextView(this@PhoneActivity).apply {
                text = title
                textSize = 14.5f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(titleColor)
            })
            textCol.addView(TextView(this@PhoneActivity).apply {
                text = subtitle
                textSize = 12f
                setTextColor(Color.parseColor("#64748B"))
                setPadding(0, dp(2), 0, 0)
            })
            val chevron = TextView(this@PhoneActivity).apply {
                text = "›"
                textSize = 22f
                setTextColor(Color.parseColor("#94A3B8"))
                setPadding(dp(8), 0, 0, 0)
            }
            addView(iconBox)
            addView(textCol)
            addView(chevron)
            setOnClickListener { onClick() }
        }

    private fun openSettingsDialog() {
        styledModal(if (isVietnamese()) "Cài đặt & Kết nối" else "Settings & Devices") { body, dialog ->
            body.addView(settingsRow(
                if (isVietnamese()) "Tìm máy gần đây" else "Scan nearby devices",
                if (isVietnamese()) "Quét Wi-Fi và chạm để kết nối nhanh" else "Scan Wi-Fi and tap to connect",
                R.drawable.ic_chip_link,
                Color.parseColor("#ECFDF5"),
            ) {
                dialog.dismiss()
                scanNearbyDevices()
            })
            body.addView(settingsRow(
                if (isVietnamese()) "Hiện mã 6 số" else "Show 6-digit PIN",
                if (isVietnamese()) "Hiện mã PIN cho máy tính / điện thoại nhập" else "Show PIN for another device to pair",
                R.drawable.ic_settings,
                Color.parseColor("#EFF6FF"),
            ) {
                dialog.dismiss()
                showSixDigitPin()
            })
            body.addView(settingsRow(
                if (isVietnamese()) "Gỡ ghép thiết bị" else "Remove paired device",
                if (isVietnamese()) "Ngắt kết nối thiết bị đã lưu" else "Unpair a connected device",
                R.drawable.ic_btn_trash,
                Color.parseColor("#FEF2F2"),
                Color.parseColor("#DC2626"),
            ) {
                dialog.dismiss()
                choosePeer { peer ->
                    task("revoke", JSONObject().put("peer", peer)) {
                        showToast(getString(R.string.android_done))
                        refreshPeerCount()
                    }
                }
            }.apply {
                (layoutParams as LinearLayout.LayoutParams).bottomMargin = 0
            })
        }
    }

    override fun onResume() {
        super.onResume()
        refreshPeerCount()
        handler.removeCallbacks(refresh)
        handler.post(refresh)
    }

    override fun onPause() {
        super.onPause()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            if (!initializedClipboard) {
                initializedClipboard = true
                lastSyncedText = currentClipboardKey()
                return
            }
            syncClipboardToPeers(force = false)
        }
    }

    private fun showToast(msg: String) {
        setTransientStatus(msg, toast = true)
    }

    private fun syncClipboardToPeers(force: Boolean) {
        val clipboard = getSystemService(ClipboardManager::class.java)
        val clip = clipboard?.primaryClip
        if (clip == null || clip.itemCount == 0) {
            if (force) showToast(if (isVietnamese()) "Clipboard đang trống" else "Clipboard is empty")
            return
        }
        val item = clip.getItemAt(0)
        val uri = item.uri
        val isImageUri = uri != null && (contentResolver.getType(uri)?.startsWith("image/") == true)

        if (isImageUri && uri != null) {
            val uriKey = "uri:$uri"
            if (!force && uriKey == lastSyncedText) return
            lastSyncedText = uriKey
            if (force) status.text = if (isVietnamese()) "● Đang gửi ảnh..." else "● Sending image..."
            worker.execute {
                val result = runCatching {
                    val bytes = contentResolver.openInputStream(uri)?.use { stream ->
                        val data = ByteArrayOutputStream()
                        val chunk = ByteArray(65536)
                        while (true) {
                            val count = stream.read(chunk)
                            if (count < 0) break
                            require(data.size() + count <= 16 * 1024 * 1024) { getString(R.string.android_image_too_large) }
                            data.write(chunk, 0, count)
                        }
                        data.toByteArray()
                    } ?: error(getString(R.string.android_cannot_read_image))
                    val peers = Native.request(this, "peers") as JSONArray
                    val encoded = Base64.encodeToString(bytes, Base64.NO_WRAP)
                    var sent = 0
                    for (i in 0 until peers.length()) {
                        val peer = peers.getString(i)
                        Native.request(this, "send", JSONObject().put("peer", peer).put("image", encoded))
                        sent++
                    }
                    Pair(sent, bytes)
                }
                runOnUiThread {
                    if (!isFinishing && !isDestroyed) {
                        result.onSuccess { (count, bytes) ->
                            if (count == 0) {
                                if (force) showToast(getString(R.string.android_no_paired_devices))
                            } else {
                                val msg = if (isVietnamese()) "Đã gửi ảnh tới $count thiết bị"
                                else "Sent image to $count device(s)"
                                setTransientStatus(msg, toast = force)
                                val dims = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                                BitmapFactory.decodeByteArray(bytes, 0, bytes.size, dims)
                                val thumbOpts = BitmapFactory.Options().apply {
                                    inSampleSize = maxOf(1, maxOf(dims.outWidth, dims.outHeight) / 120)
                                }
                                val thumb = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, thumbOpts)
                                val kb = (bytes.size + 1023) / 1024
                                recordHistory(
                                    "out-${System.currentTimeMillis()}",
                                    "image",
                                    "out",
                                    "${dims.outWidth}×${dims.outHeight} · $kb KiB",
                                    null,
                                    bytes,
                                    thumb
                                )
                            }
                        }.onFailure { err ->
                            val msg = err.message ?: if (isVietnamese()) "Gửi ảnh thất bại" else "Failed to send image"
                            if (force) showToast(msg) else status.text = msg
                        }
                    }
                }
            }
            return
        }

        val text = item.coerceToText(this)?.toString()?.trim().orEmpty()
        if (text.isEmpty()) {
            if (force) showToast(if (isVietnamese()) "Clipboard đang trống" else "Clipboard is empty")
            return
        }
        if (!force && text == lastSyncedText) return
        lastSyncedText = text
        if (force) status.text = if (isVietnamese()) "● Đang gửi clipboard..." else "● Sending clipboard..."
        worker.execute {
            val result = runCatching {
                val peers = Native.request(this, "peers") as JSONArray
                var sent = 0
                for (i in 0 until peers.length()) {
                    val peer = peers.getString(i)
                    Native.request(this, "send", JSONObject().put("peer", peer).put("text", text))
                    sent++
                }
                sent
            }
            runOnUiThread {
                if (!isFinishing && !isDestroyed) {
                    result.onSuccess { count ->
                        if (count == 0) {
                            if (force) showToast(getString(R.string.android_no_paired_devices))
                        } else {
                            val msg = if (isVietnamese()) "● Đã tự động gửi tới $count thiết bị"
                            else "● Auto-sent to $count device(s)"
                            setTransientStatus(msg, toast = force)
                            recordHistory(
                                "out-${System.currentTimeMillis()}",
                                if (text.startsWith("http://") || text.startsWith("https://")) "url" else "text",
                                "out",
                                text.take(120),
                                text
                            )
                        }
                    }.onFailure { err ->
                        val msg = err.message ?: if (isVietnamese()) "Gửi thất bại" else "Send failed"
                        if (force) showToast(msg) else status.text = msg
                    }
                }
            }
        }
    }

    override fun onDestroy() {
        getSystemService(ClipboardManager::class.java)?.removePrimaryClipChangedListener(clipListener)
        handler.removeCallbacks(resetStatusRunnable)
        handler.removeCallbacks(refresh)
        worker.shutdown()
        super.onDestroy()
    }

    private fun chooseLanguage() {
        val labels = arrayOf(getString(R.string.android_lang_system), "English (en)", "Tiếng Việt (vi)")
        val codes = arrayOf("", "en", "vi")
        AlertDialog.Builder(this).setTitle(getString(R.string.android_language))
            .setItems(labels) { _, index ->
                val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                prefs.edit().putString(KEY_LANG, codes[index]).apply()
                recreate()
            }
            .setNegativeButton(getString(R.string.android_cancel), null).show()
    }

    private fun task(command: String, args: JSONObject = JSONObject(), done: (Any?) -> Unit = {
        status.text = getString(R.string.android_done)
    }) {
        worker.execute {
            val result = runCatching { Native.request(this, command, args) }
            runOnUiThread {
                if (!isFinishing && !isDestroyed) {
                    result.onSuccess(done).onFailure { status.text = it.message }
                }
            }
        }
    }

    private fun localDeviceName(): String {
        val model = android.os.Build.MODEL?.trim().orEmpty()
        return if (model.isNotEmpty()) model else "Android"
    }

    private fun savePeerName(id: String, name: String?) {
        val cleaned = name?.trim().orEmpty()
        if (cleaned.isEmpty()) return
        getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString("peer_name_$id", cleaned)
            .apply()
    }

    private fun peerDisplayName(id: String): String {
        val saved = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getString("peer_name_$id", null)
        if (!saved.isNullOrBlank()) return saved
        return if (isVietnamese()) "Thiết bị ${id.take(6).uppercase()}" else "Device ${id.take(6).uppercase()}"
    }

    private fun localIpv4(): String {
        runCatching {
            val ifaces = NetworkInterface.getNetworkInterfaces()
            while (ifaces.hasMoreElements()) {
                val addrs = ifaces.nextElement().inetAddresses
                while (addrs.hasMoreElements()) {
                    val addr = addrs.nextElement()
                    if (!addr.isLoopbackAddress && addr is Inet4Address) {
                        return addr.hostAddress ?: continue
                    }
                }
            }
        }
        return "Wi-Fi IP"
    }

    private fun readFramedJson(socket: Socket): JSONObject {
        val input = DataInputStream(socket.getInputStream())
        val len = input.readInt()
        require(len in 1..4096) { "invalid frame size" }
        val buf = ByteArray(len)
        input.readFully(buf)
        return JSONObject(String(buf, Charsets.UTF_8))
    }

    private fun writeFramedJson(socket: Socket, json: JSONObject) {
        val bytes = json.toString().toByteArray(Charsets.UTF_8)
        val out = DataOutputStream(socket.getOutputStream())
        out.writeInt(bytes.size)
        out.write(bytes)
        out.flush()
    }

    private fun certSha256(codeB64Url: String): String {
        val der = Base64.decode(codeB64Url.trim(), Base64.URL_SAFE or Base64.NO_PADDING)
        val digest = MessageDigest.getInstance("SHA-256").digest(der)
        return digest.joinToString("") { "%02x".format(it) }
    }

    private fun showSixDigitPin() {
        val pin = "%06d".format(SecureRandom().nextInt(1_000_000))
        val formatted = "${pin.substring(0, 3)} ${pin.substring(3)}"
        val ip = localIpv4()
        var server: ServerSocket? = null
        val dialog = styledModal(
            if (isVietnamese()) "Mã ghép nối 6 số" else "6-Digit Pairing PIN",
            onDismiss = { runCatching { server?.close() } }
        ) { body, dlg ->
            val pinCard = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER
                background = roundedBg(Color.parseColor("#EFF6FF"), 18)
                setPadding(dp(16), dp(18), dp(16), dp(18))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(12) }
            }
            pinCard.addView(TextView(this).apply {
                text = formatted
                textSize = 36f
                letterSpacing = 0.14f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(Color.parseColor("#2563EB"))
                gravity = Gravity.CENTER
            })
            pinCard.addView(TextView(this).apply {
                text = if (isVietnamese()) "IP máy này: $ip · Hiệu lực 2 phút"
                else "This device IP: $ip · Valid 2 min"
                textSize = 12.5f
                setTextColor(Color.parseColor("#475569"))
                gravity = Gravity.CENTER
                setPadding(0, dp(6), 0, 0)
            })
            body.addView(pinCard)
            body.addView(pillButton(
                getString(R.string.android_close),
                roundedBg(Color.parseColor("#F1F5F9"), 13),
                Color.parseColor("#0F172A")
            ) { dlg.dismiss() })
        }

        Thread {
            runCatching {
                val myIdent = Native.request(this, "identity") as JSONObject
                val myCode = myIdent.getString("code")
                val ss = ServerSocket(43729).apply { soTimeout = 120_000 }
                server = ss
                var attempts = 0
                while (attempts < 3 && !ss.isClosed) {
                    val sock = ss.accept()
                    attempts++
                    sock.soTimeout = 8000
                    val req = readFramedJson(sock)
                    val gotPin = req.optString("pin").filter { it.isDigit() }
                    if (gotPin != pin) {
                        writeFramedJson(sock, JSONObject().put("ok", false).put("error", "invalid PIN"))
                        sock.close()
                        continue
                    }
                    val peerCode = req.getString("cert_b64")
                    val peerFp = certSha256(peerCode)
                    Native.request(this, "pair", JSONObject().put("code", peerCode).put("fingerprint", peerFp))
                    savePeerName(peerFp, req.optString("device_name"))
                    writeFramedJson(
                        sock,
                        JSONObject()
                            .put("ok", true)
                            .put("cert_b64", myCode)
                            .put("device_name", localDeviceName())
                    )
                    sock.close()
                    ss.close()
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) {
                            dialog.dismiss()
                            status.text = if (isVietnamese()) "● Đã ghép nối thành công!" else "● Paired successfully!"
                        }
                    }
                    break
                }
            }.onFailure { err ->
                runOnUiThread {
                    if (!isFinishing && !isDestroyed && dialog.isShowing) {
                        status.text = err.message
                    }
                }
            }
        }.start()
    }

    private fun connectPinToHost(targetIp: String, displayName: String, pin: String) {
        worker.execute {
            val res = runCatching {
                require(pin.length == 6) {
                    if (isVietnamese()) "Cần nhập đủ 6 chữ số" else "PIN must be 6 digits"
                }
                val myIdent = Native.request(this, "identity") as JSONObject
                val myCode = myIdent.getString("code")
                Socket().use { sock ->
                    sock.connect(InetSocketAddress(targetIp, 43729), 3000)
                    sock.soTimeout = 8000
                    writeFramedJson(
                        sock,
                        JSONObject()
                            .put("pin", pin)
                            .put("cert_b64", myCode)
                            .put("device_name", localDeviceName())
                    )
                    val resp = readFramedJson(sock)
                    require(resp.optBoolean("ok")) { resp.optString("error", "PIN rejected") }
                    val peerCode = resp.getString("cert_b64")
                    val peerFp = certSha256(peerCode)
                    Native.request(this, "pair", JSONObject().put("code", peerCode).put("fingerprint", peerFp))
                    val remoteName = resp.optString("device_name").ifBlank { displayName }
                    savePeerName(peerFp, remoteName)
                    remoteName
                }
            }
            runOnUiThread {
                if (!isFinishing && !isDestroyed) {
                    res.onSuccess { name ->
                        showToast(
                            if (isVietnamese()) "Đã kết nối với $name!"
                            else "Connected to $name!"
                        )
                    }.onFailure { err ->
                        showToast(err.message ?: if (isVietnamese()) "Kết nối thất bại" else "Connection failed")
                    }
                }
            }
        }
    }

    private fun promptPinForDevice(targetIp: String, displayName: String) {
        val pinInput = EditText(this).apply {
            hint = if (isVietnamese()) "Nhập 6 số hiện trên $displayName" else "Enter 6-digit PIN from $displayName"
            inputType = android.text.InputType.TYPE_CLASS_NUMBER
            gravity = Gravity.CENTER
            textSize = 22f
            typeface = Typeface.DEFAULT_BOLD
            setSingleLine(true)
        }
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(14), dp(20), dp(4))
            addView(pinInput)
        }
        AlertDialog.Builder(this)
            .setTitle(displayName)
            .setView(box)
            .setPositiveButton(if (isVietnamese()) "Kết nối" else "Connect") { _, _ ->
                val pin = pinInput.text.toString().filter { it.isDigit() }
                connectPinToHost(targetIp, displayName, pin)
            }
            .setNegativeButton(getString(R.string.android_cancel), null)
            .show()
    }

    private fun scanNearbyDevices() {
        val nearbyHeader = TextView(this).apply {
            text = if (isVietnamese()) "Đang quét thiết bị gần đây trên Wi-Fi..." else "Scanning nearby Wi-Fi devices..."
            textSize = 13f
            setTextColor(Color.parseColor("#64748B"))
            setPadding(0, dp(4), 0, dp(10))
        }
        val nearbyList = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        val body = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(18), dp(10), dp(18), dp(8))
            addView(nearbyHeader)
            addView(nearbyList)
        }

        val myIp = localIpv4()
        val nsd = getSystemService(Context.NSD_SERVICE) as? NsdManager
        val discovered = LinkedHashMap<String, Pair<String, String>>() // ip -> (name, id)
        val pairedIds = HashSet<String>()
        var discoveryListener: NsdManager.DiscoveryListener? = null
        var scanDialog: AlertDialog? = null

        fun renderNearby() {
            nearbyList.removeAllViews()
            if (discovered.isEmpty()) {
                nearbyHeader.text = if (isVietnamese()) "Đang quét thiết bị gần đây trên Wi-Fi..." else "Scanning nearby Wi-Fi devices..."
                return
            }
            nearbyHeader.text = if (isVietnamese()) "Chạm vào thiết bị để kết nối:" else "Tap a device to connect:"
            discovered.forEach { (ip, pair) ->
                val (label, peerId) = pair
                val alreadyPaired = peerId.isNotEmpty() && pairedIds.contains(peerId)
                val row = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = roundedBg(
                        if (alreadyPaired) Color.parseColor("#ECFDF5") else Color.parseColor("#EFF6FF"),
                        14
                    )
                    setPadding(dp(14), dp(12), dp(14), dp(12))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(8) }
                    setOnClickListener {
                        if (alreadyPaired) {
                            showToast(
                                if (isVietnamese()) "$label đã được kết nối sẵn"
                                else "$label is already connected"
                            )
                        } else {
                            scanDialog?.dismiss()
                            promptPinForDevice(ip, label)
                        }
                    }
                }
                val titleCol = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                }
                titleCol.addView(TextView(this).apply {
                    text = label
                    textSize = 15f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#0F172A"))
                })
                titleCol.addView(TextView(this).apply {
                    text = ip
                    textSize = 12f
                    setTextColor(Color.parseColor("#64748B"))
                })
                val badge = TextView(this).apply {
                    text = if (alreadyPaired) {
                        if (isVietnamese()) "✓ Đã ghép" else "✓ Paired"
                    } else {
                        if (isVietnamese()) "Kết nối" else "Connect"
                    }
                    textSize = 12.5f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(if (alreadyPaired) Color.parseColor("#059669") else Color.parseColor("#2563EB"))
                }
                row.addView(titleCol)
                row.addView(badge)
                nearbyList.addView(row)
            }
        }

        worker.execute {
            runCatching {
                val arr = Native.request(this, "peers") as JSONArray
                for (i in 0 until arr.length()) pairedIds.add(arr.getString(i))
            }
            runOnUiThread { renderNearby() }
        }

        if (nsd != null) {
            val listener = object : NsdManager.DiscoveryListener {
                override fun onDiscoveryStarted(serviceType: String) {}
                override fun onDiscoveryStopped(serviceType: String) {}
                override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                    runCatching { nsd.stopServiceDiscovery(this) }
                }
                override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                    runCatching { nsd.stopServiceDiscovery(this) }
                }
                override fun onServiceLost(serviceInfo: NsdServiceInfo) {}
                override fun onServiceFound(serviceInfo: NsdServiceInfo) {
                    @Suppress("DEPRECATION")
                    nsd.resolveService(serviceInfo, object : NsdManager.ResolveListener {
                        override fun onResolveFailed(info: NsdServiceInfo, errorCode: Int) {}
                        override fun onServiceResolved(info: NsdServiceInfo) {
                            @Suppress("DEPRECATION")
                            val host = info.host?.hostAddress ?: return
                            if (host == myIp || host == "127.0.0.1") return
                            val txtName = info.attributes["name"]?.toString(Charsets.UTF_8)?.trim().orEmpty()
                            val txtId = info.attributes["id"]?.toString(Charsets.UTF_8)?.trim().orEmpty()
                            val label = if (txtName.isNotEmpty()) txtName else {
                                if (isVietnamese()) "Máy ICOPY" else "ICOPY Device"
                            }
                            if (txtId.isNotEmpty() && txtName.isNotEmpty()) {
                                savePeerName(txtId, txtName)
                            }
                            runOnUiThread {
                                if (!isFinishing && !isDestroyed) {
                                    discovered[host] = Pair(label, txtId)
                                    renderNearby()
                                }
                            }
                        }
                    })
                }
            }
            discoveryListener = listener
            runCatching { nsd.discoverServices("_icopy._tcp.", NsdManager.PROTOCOL_DNS_SD, listener) }
        }

        scanDialog = AlertDialog.Builder(this)
            .setTitle(if (isVietnamese()) "Tìm máy gần đây" else "Nearby Devices")
            .setView(body)
            .setOnDismissListener {
                discoveryListener?.let { l -> runCatching { nsd?.stopServiceDiscovery(l) } }
            }
            .setNeutralButton(if (isVietnamese()) "Nhập IP thủ công" else "Manual IP") { _, _ ->
                pairWithManualIp()
            }
            .setNegativeButton(getString(R.string.android_close), null)
            .show()
    }

    private fun pairWithManualIp() {
        val ipInput = EditText(this).apply {
            hint = if (isVietnamese()) "IP máy bên kia (vd: 192.168.1.151)" else "Other device IP (e.g. 192.168.1.151)"
            setSingleLine(true)
        }
        val pinInput = EditText(this).apply {
            hint = if (isVietnamese()) "Nhập mã PIN 6 số" else "Enter 6-digit PIN"
            inputType = android.text.InputType.TYPE_CLASS_NUMBER
            setSingleLine(true)
        }
        val inputs = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(18), dp(10), dp(18), 0)
            addView(ipInput)
            addView(pinInput)
        }
        AlertDialog.Builder(this)
            .setTitle(if (isVietnamese()) "Nhập IP & Mã 6 số" else "Manual IP & 6-Digit PIN")
            .setView(inputs)
            .setPositiveButton(if (isVietnamese()) "Kết nối" else "Connect") { _, _ ->
                connectPinToHost(
                    ipInput.text.toString().trim(),
                    ipInput.text.toString().trim(),
                    pinInput.text.toString().filter { it.isDigit() }
                )
            }
            .setNegativeButton(getString(R.string.android_cancel), null)
            .show()
    }

    private fun choosePeer(action: (String) -> Unit) = task("peers") { value ->
        val peers = value as JSONArray
        val ids = Array(peers.length()) { peers.getString(it) }
        if (ids.isEmpty()) {
            status.text = getString(R.string.android_no_paired_devices)
        } else {
            AlertDialog.Builder(this).setTitle(getString(R.string.android_choose_device))
                .setItems(ids.map { peerDisplayName(it) }.toTypedArray()) { _, index -> action(ids[index]) }
                .setNegativeButton(getString(R.string.android_cancel), null).show()
        }
    }

    private fun handleShare(intent: Intent) {
        val action = intent.action
        if (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE) return
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        val uri = if (action == Intent.ACTION_SEND_MULTIPLE) {
            IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)?.firstOrNull()
        } else {
            val streamUri = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
            if (streamUri != null && (intent.type?.startsWith("image/") == true || contentResolver.getType(streamUri)?.startsWith("image/") == true)) {
                streamUri
            } else null
        }
        if (text == null && uri == null) {
            showToast(getString(R.string.android_unsupported_share))
            return
        }
        val sendToPeer: (String) -> Unit = { peer ->
            worker.execute {
                val result = runCatching {
                    val args = JSONObject().put("peer", peer)
                    if (uri != null) {
                        require(uri.scheme == "content") { getString(R.string.android_need_content_uri) }
                        val bytes = contentResolver.openInputStream(uri)?.use { stream ->
                            val data = ByteArrayOutputStream()
                            val chunk = ByteArray(65536)
                            while (true) {
                                val count = stream.read(chunk)
                                if (count < 0) break
                                require(data.size() + count <= 16 * 1024 * 1024) { getString(R.string.android_image_too_large) }
                                data.write(chunk, 0, count)
                            }
                            data.toByteArray()
                        } ?: error(getString(R.string.android_cannot_read_image))
                        args.put("image", Base64.encodeToString(bytes, Base64.NO_WRAP))
                    } else {
                        args.put("text", text)
                    }
                    Native.request(this, "send", args)
                }
                runOnUiThread {
                    showToast(result.exceptionOrNull()?.message ?: getString(R.string.android_sent))
                }
            }
        }
        task("peers") { value ->
            val peers = value as JSONArray
            val ids = Array(peers.length()) { peers.getString(it) }
            when {
                ids.isEmpty() -> showToast(getString(R.string.android_no_paired_devices))
                ids.size == 1 -> sendToPeer(ids[0])
                else -> AlertDialog.Builder(this).setTitle(getString(R.string.android_choose_device))
                    .setItems(ids.map { peerDisplayName(it) }.toTypedArray()) { _, index -> sendToPeer(ids[index]) }
                    .setNegativeButton(getString(R.string.android_cancel), null).show()
            }
        }
    }

    private fun showOffer(offer: JSONObject) {
        latest = offer
        val id = offer.optString("id", "in-${System.currentTimeMillis()}")
        val kind = offer.getString("kind")
        val value = offer.getString("value")
        if (kind == "image") {
            val bytes = Base64.decode(value, Base64.DEFAULT)
            val dimensions = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, dimensions)
            val options = BitmapFactory.Options().apply {
                inSampleSize = maxOf(1, maxOf(dimensions.outWidth, dimensions.outHeight) / 400)
            }
            val previewBmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
            val thumbOpts = BitmapFactory.Options().apply {
                inSampleSize = maxOf(1, maxOf(dimensions.outWidth, dimensions.outHeight) / 120)
            }
            val thumbBmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, thumbOpts)
            val kb = (bytes.size + 1023) / 1024
            latestImageBytes = bytes
            image.visibility = View.VISIBLE
            image.setImageBitmap(previewBmp)
            preview.text = "${getString(R.string.android_received_image)} (${dimensions.outWidth}×${dimensions.outHeight} · $kb KiB)"
            recordHistory(id, "image", "in", "${dimensions.outWidth}×${dimensions.outHeight} · $kb KiB", null, bytes, thumbBmp)
            setTransientStatus(if (isVietnamese()) "● Đã nhận ảnh mới" else "● Image received")
        } else if (kind == "handoff") {
            latestImageBytes = null
            lastSyncedText = value
            image.visibility = View.GONE
            image.setImageDrawable(null)
            preview.text = getString(R.string.android_received_handoff, value.take(500))
            recordHistory(id, "handoff", "in", value.take(120), value)
            setTransientStatus(if (isVietnamese()) "● Đã nhận trang Safari" else "● Safari page received")
        } else {
            latestImageBytes = null
            lastSyncedText = value
            image.visibility = View.GONE
            image.setImageDrawable(null)
            preview.text = value.take(500)
            recordHistory(id, kind, "in", value.take(120), value)
            setTransientStatus(if (isVietnamese()) "● Đã nhận nội dung mới" else "● Content received")
        }
    }

    private fun publishPreview() {
        val offer = Native.request(this, "preview") as? JSONObject ?: return
        val peers = Native.request(this, "peers") as JSONArray
        val snapshot = offer.toString() + peers.toString()
        if (snapshot == watchSnapshot) return
        val request = PutDataMapRequest.create("/icopy/preview")
        request.dataMap.putString("id", offer.getString("id"))
        request.dataMap.putString("kind", offer.getString("kind"))
        request.dataMap.putString("peers", peers.toString())
        if (offer.getString("kind") == "image") {
            request.dataMap.putAsset("image", Asset.createFromBytes(Base64.decode(offer.getString("value"), Base64.DEFAULT)))
        } else {
            request.dataMap.putString("text", offer.getString("value"))
        }
        Wearable.getDataClient(this).putDataItem(request.asPutDataRequest().setUrgent())
            .addOnSuccessListener { watchSnapshot = snapshot }
    }

    private fun useOffer(share: Boolean) {
        val offer = latest ?: return
        runCatching {
            val kind = offer.getString("kind")
            val value = offer.getString("value")
            val clipboard = getSystemService(ClipboardManager::class.java)
            if (kind != "image") {
                if (share && (kind == "url" || kind == "handoff")) {
                    startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(value)))
                } else {
                    lastSyncedText = value
                    clipboard.setPrimaryClip(ClipData.newPlainText("ICOPY", value))
                    setTransientStatus(getString(R.string.android_done), toast = true)
                }
                return
            }
            val bytes = Base64.decode(value, Base64.DEFAULT)
            val extension = when (BitmapFactory.Options().apply {
                inJustDecodeBounds = true
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size, this)
            }.outMimeType) {
                "image/jpeg" -> "jpg"
                "image/webp" -> "webp"
                else -> "png"
            }
            val directory = File(cacheDir, "shared").apply { mkdirs() }
            directory.listFiles()?.filter { it.nameWithoutExtension != offer.getString("id") }?.forEach { it.delete() }
            val file = File(directory, "${offer.getString("id")}.$extension").apply { writeBytes(bytes) }
            val uri = FileProvider.getUriForFile(this, "local.icopy.images", file)
            if (share) {
                val send = Intent(Intent.ACTION_SEND).setType(contentResolver.getType(uri) ?: "image/*")
                    .putExtra(Intent.EXTRA_STREAM, uri)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                startActivity(Intent.createChooser(send, getString(R.string.android_share_image)))
            } else {
                lastSyncedText = "uri:$uri"
                clipboard.setPrimaryClip(ClipData.newUri(contentResolver, "ICOPY", uri))
                setTransientStatus(getString(R.string.android_done), toast = true)
            }
        }.onFailure { status.text = it.message }
    }
}
