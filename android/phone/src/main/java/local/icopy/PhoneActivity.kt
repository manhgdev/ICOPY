package local.icopy

import android.app.Activity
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
        private const val MAX_HISTORY = 100
        private const val MAX_HISTORY_IMAGE_BYTES = 24 * 1024 * 1024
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
    private val transferPool = Executors.newFixedThreadPool(6)
    private val peerFanoutPool = Executors.newCachedThreadPool()
    private val handler = Handler(Looper.getMainLooper())
    private lateinit var status: TextView
    private lateinit var preview: TextView
    private lateinit var image: ImageView
    private lateinit var sendProgressWrap: LinearLayout
    private lateinit var transferJobsList: LinearLayout
    private data class LocalSendJob(
        val id: String,
        @Volatile var filename: String,
        @Volatile var label: String,
        @Volatile var pct: Int = 0,
        @Volatile var inRust: Boolean = false,
        val cancelFlag: java.util.concurrent.atomic.AtomicBoolean = java.util.concurrent.atomic.AtomicBoolean(false),
    )
    private val localSendJobs = java.util.concurrent.ConcurrentHashMap<String, LocalSendJob>()
    private val transferPollRunning = java.util.concurrent.atomic.AtomicBoolean(false)
    private lateinit var historyContainer: LinearLayout
    private lateinit var historyScroll: ScrollView
    private lateinit var clearAllHistoryBtn: TextView
    private lateinit var peerCountView: TextView
    private lateinit var accountChip: TextView
    private var rootPageView: View? = null
    private var openModalBlurCount = 0
    private var lastAuthState: JSONObject? = null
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

    private var refreshTicks = 0
    private val refresh = object : Runnable {
        override fun run() {
            if (polling) return
            polling = true
            val known = latest?.optString("id").orEmpty()
            refreshTicks++
            val shouldRefreshStatus = (refreshTicks % 3 == 0)
            worker.execute {
                val result = runCatching {
                    val offer = Native.request(this@PhoneActivity, "latest", JSONObject().put("known", known)) as? JSONObject
                    val activeTx = runCatching { Native.request(this@PhoneActivity, "transfers") as? JSONArray }.getOrNull()
                    if (activeTx != null && activeTx.length() > 0) {
                        refreshTransferJobsUi(activeTx)
                        ensureTransferPoller()
                    }
                    publishPreview()
                    offer
                }
                runOnUiThread {
                    polling = false
                    if (!isFinishing && !isDestroyed) {
                        result.onSuccess { it?.let(::showOffer) }.onFailure { status.text = it.message }
                        if (shouldRefreshStatus) refreshPeerCount()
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
                    imageTintList = android.content.res.ColorStateList.valueOf(textColor)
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
        androidx.core.view.WindowCompat.setDecorFitsSystemWindows(window, false)
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.Q) {
            window.isNavigationBarContrastEnforced = false
        }
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility =
            View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR
        val wide = isWideScreen()
        val compactLand = resources.configuration.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE &&
            resources.configuration.screenHeightDp < 520
        val fontBoost = if (wide && !compactLand) 1.15f else 1.0f

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F4F8FC"))
            val padH = if (compactLand) dp(16) else if (wide) dp(32) else dp(18)
            val padTop = if (compactLand) dp(6) else if (wide) dp(24) else dp(16)
            val padBottom = if (compactLand) dp(4) else dp(24)
            setPadding(padH, padTop, padH, padBottom)
        }

        // Top bar: Real vector link icon + ICOPY + (inline status on compact landscape) + Cloud + Language pill
        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = if (compactLand) dp(8) else dp(16) }
        }
        val logoBadge = ImageView(this).apply {
            setImageResource(R.drawable.ic_launcher_foreground)
            scaleType = ImageView.ScaleType.CENTER_CROP
            background = gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), if (compactLand) 10 else 14)
            clipToOutline = true
            elevation = dp(4).toFloat()
            val sz = if (compactLand) dp(34) else dp(46)
            layoutParams = LinearLayout.LayoutParams(sz, sz).apply { marginEnd = dp(10) }
        }
        val titleText = TextView(this).apply {
            text = getString(R.string.app_name)
            textSize = if (compactLand) 18f else 22f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#0F172A"))
            layoutParams = if (compactLand) {
                LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT)
                    .apply { marginEnd = dp(10) }
            } else {
                LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            }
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
        accountChip = TextView(this).apply {
            text = if (isVietnamese()) "Đăng nhập" else "Sign in"
            textSize = 12.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#0F172A"))
            gravity = Gravity.CENTER_VERTICAL
            setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_user, 0, 0, 0)
            compoundDrawableTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#0F172A"))
            compoundDrawablePadding = dp(5)
            background = roundedBg(Color.WHITE, 99, Color.parseColor("#DDE5F0"))
            elevation = dp(1).toFloat()
            minimumHeight = dp(36)
            setPadding(dp(11), dp(6), dp(12), dp(6))
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginEnd = dp(8) }
            setOnClickListener { openAccountModal() }
        }
        status = TextView(this).apply {
            text = if (isVietnamese()) "● Đang sẵn sàng đồng bộ" else "● Ready to sync"
            textSize = if (compactLand) 11.5f else 12.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#047857"))
            gravity = Gravity.CENTER
            background = roundedBg(Color.parseColor("#ECFDF5"), 99, Color.parseColor("#A7F3D0"))
            setPadding(if (compactLand) dp(11) else dp(16), if (compactLand) dp(5) else dp(7), if (compactLand) dp(11) else dp(16), if (compactLand) dp(5) else dp(7))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
        topBar.addView(logoBadge)
        topBar.addView(titleText)
        if (compactLand) {
            topBar.addView(status)
            topBar.addView(View(this).apply {
                layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
            })
        }
        topBar.addView(accountChip)
        topBar.addView(langBtn)
        root.addView(topBar)

        if (!compactLand) {
            // Hero headline (auto-scales larger on Tablet/Landscape)
            val headline = TextView(this).apply {
                text = getString(R.string.app_slogan)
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
            statusWrap.addView(status)
            root.addView(statusWrap)
        }

        // Main Clipboard Card
        val clipCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = cardBg()
            elevation = dp(2).toFloat()
            val cp = if (compactLand) dp(12) else dp(16)
            setPadding(cp, cp, cp, cp)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = if (compactLand) dp(6) else dp(14) }
        }
        val clipTitle = TextView(this).apply {
            text = if (isVietnamese()) "CLIPBOARD GẦN NHẤT" else "LATEST CLIPBOARD"
            textSize = 11f
            letterSpacing = 0.06f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#64748B"))
            setPadding(0, 0, 0, if (compactLand) dp(6) else dp(8))
        }
        preview = TextView(this).apply {
            text = getString(R.string.android_no_content)
            textSize = if (compactLand) 13.5f else 14.5f
            setTextColor(Color.parseColor("#334155"))
            background = roundedBg(Color.parseColor("#F1F5F9"), 14)
            if (compactLand) {
                gravity = Gravity.TOP or Gravity.START
                ellipsize = TextUtils.TruncateAt.END
                setPadding(dp(12), dp(10), dp(12), dp(10))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    0,
                    1f
                )
            } else {
                setPadding(dp(14), dp(13), dp(14), dp(13))
            }
        }
        image = ImageView(this).apply {
            adjustViewBounds = true
            maxHeight = if (compactLand) dp(96) else dp(200)
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = if (compactLand) dp(6) else dp(10) }
            setOnClickListener {
                latestImageBytes?.let { bytes -> showZoomedImage(bytes) }
            }
        }
        val actionRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = if (compactLand) dp(8) else dp(12) }
        }
        val copyBtn = pillButton(
            getString(R.string.android_copy),
            roundedBg(Color.parseColor("#F1F5F9"), 13),
            Color.parseColor("#0F172A"),
            R.drawable.ic_btn_copy
        ) { useOffer(false) }.apply {
            if (compactLand) { minimumHeight = dp(38); setPadding(dp(10), dp(7), dp(10), dp(7)) }
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                .apply { marginEnd = dp(8) }
        }
        val openBtn = pillButton(
            if (isVietnamese()) "Mở / Chia sẻ" else "Open / Share",
            gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#3B82F6"), 13),
            Color.WHITE,
            R.drawable.ic_btn_share
        ) { useOffer(true) }.apply {
            if (compactLand) { minimumHeight = dp(38); setPadding(dp(10), dp(7), dp(10), dp(7)) }
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        actionRow.addView(copyBtn)
        actionRow.addView(openBtn)

        val pushBtn = pillButton(
            if (compactLand) (if (isVietnamese()) "Gửi clipboard" else "Send clip") else getString(R.string.android_send_clipboard),
            gradientBg(Color.parseColor("#0EA5E9"), Color.parseColor("#10B981"), 13),
            Color.WHITE,
            R.drawable.ic_btn_send
        ) { syncClipboardToPeers(force = true) }.apply {
            if (compactLand) { minimumHeight = dp(38); setPadding(dp(10), dp(7), dp(10), dp(7)) }
            layoutParams = if (compactLand) {
                LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) }
            } else {
                LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT)
                    .apply { topMargin = dp(9) }
            }
        }

        val sendFileBtn = pillButton(
            if (compactLand) (if (isVietnamese()) "Gửi file" else "Send file") else (if (isVietnamese()) "Gửi File / Ảnh / Video" else "Send File / Media"),
            roundedBg(Color.parseColor("#EFF6FF"), 13, Color.parseColor("#BFDBFE")),
            Color.parseColor("#1D4ED8"),
            R.drawable.ic_btn_file
        ) {
            val pick = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                type = "*/*"
            }
            @Suppress("DEPRECATION")
            startActivityForResult(pick, 43731)
        }.apply {
            if (compactLand) { minimumHeight = dp(38); setPadding(dp(10), dp(7), dp(10), dp(7)) }
            layoutParams = if (compactLand) {
                LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            } else {
                LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT)
                    .apply { topMargin = dp(8) }
            }
        }

        transferJobsList = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
        sendProgressWrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg(Color.parseColor("#F1F5F9"), 12)
            setPadding(dp(10), dp(7), dp(10), dp(7))
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(7) }
            addView(transferJobsList)
        }
        clipCard.addView(clipTitle)
        clipCard.addView(preview)
        clipCard.addView(image)
        clipCard.addView(sendProgressWrap)
        clipCard.addView(actionRow)
        if (compactLand) {
            val sendRow = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(7) }
            }
            sendRow.addView(pushBtn)
            sendRow.addView(sendFileBtn)
            clipCard.addView(sendRow)
        } else {
            clipCard.addView(pushBtn)
            clipCard.addView(sendFileBtn)
        }

        // Recent History Card (with per-item delete ×)
        val histCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = cardBg()
            elevation = dp(2).toFloat()
            val hp = if (compactLand) dp(12) else dp(16)
            setPadding(hp, if (compactLand) dp(11) else dp(15), hp, if (compactLand) dp(11) else dp(15))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = if (compactLand) dp(6) else dp(14) }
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
        clearAllHistoryBtn = TextView(this).apply {
            text = if (isVietnamese()) "Xóa hết" else "Clear all"
            textSize = 12f * fontBoost
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#E11D48"))
            gravity = Gravity.CENTER_VERTICAL
            background = roundedBg(Color.parseColor("#FFF1F2"), 99)
            setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_trash, 0, 0, 0)
            compoundDrawableTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#E11D48"))
            compoundDrawablePadding = dp(4)
            setPadding(dp(6), dp(4), dp(6), dp(4))
            visibility = View.GONE
            setOnClickListener {
                history.clear()
                renderHistory()
            }
        }
        histHeader.addView(histTitle)
        histHeader.addView(clearAllHistoryBtn)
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

        // Responsive container: 2 equal full-height columns on compact landscape, 2 columns on Tablet, 1 column on Phone
        if (compactLand) {
            val columns = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    0,
                    1f
                )
            }
            clipCard.layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.MATCH_PARENT, 1.05f)
                .apply { marginEnd = dp(12) }
            histCard.layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.MATCH_PARENT, 1f)
            columns.addView(clipCard)
            columns.addView(histCard)
            root.addView(columns)
        } else if (wide) {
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

        // Outer vertical container: full-height non-scrolling root on compact landscape (cards scroll internally),
        // or ScrollView on portrait/tablet + ultra-slim pinned footer at bottom
        val page = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F4F8FC"))
        }
        if (compactLand) {
            root.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
            page.addView(root)
        } else {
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
        }

        // Pinned bottom bar: 3 pastel chips (hidden on compact phone landscape) + thin divider + footer
        val bottomWrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F4F8FC"))
            val padH = if (compactLand) dp(16) else if (wide) dp(32) else dp(18)
            setPadding(padH, if (compactLand) dp(0) else dp(8), padH, if (compactLand) dp(0) else dp(14))
        }
        if (!compactLand) {
            val chipsRow = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(12) }
            }
            chipsRow.addView(chipView(if (isVietnamese()) "Văn bản (10 MiB)" else "Text (10 MiB)", Color.parseColor("#EFF6FF"), Color.parseColor("#1D4ED8"), R.drawable.ic_chip_text))
            chipsRow.addView(chipView(if (isVietnamese()) "Liên kết" else "Links", Color.parseColor("#ECFDF5"), Color.parseColor("#047857"), R.drawable.ic_chip_link))
            chipsRow.addView(chipView("Media Full HD", Color.parseColor("#EFF6FF"), Color.parseColor("#1D4ED8"), R.drawable.ic_chip_image))
            bottomWrap.addView(chipsRow)
        }

        bottomWrap.addView(View(this).apply {
            setBackgroundColor(Color.parseColor("#E2E8F0"))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                dp(1)
            ).apply { bottomMargin = if (compactLand) dp(6) else dp(10) }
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
            textSize = if (compactLand) 12f else 12.5f
            setTextColor(Color.parseColor("#64748B"))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, if (compactLand) dp(4) else dp(6), 0, if (compactLand) dp(4) else dp(6))
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                .apply { marginEnd = dp(6) }
        }
        val webQrFooterBtn = TextView(this).apply {
            text = "Web QR"
            textSize = if (compactLand) 11.5f else 12.5f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#2563EB"))
            gravity = Gravity.CENTER_VERTICAL
            setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_globe, 0, 0, 0)
            compoundDrawableTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#2563EB"))
            compoundDrawablePadding = dp(4)
            background = roundedBg(Color.parseColor("#EFF6FF"), 99)
            setPadding(dp(9), dp(4), dp(10), dp(4))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginEnd = dp(6) }
            setOnClickListener { openWebShareModal() }
        }
        val settingsBtn = TextView(this).apply {
            text = if (isVietnamese()) "Cài đặt & Kết nối" else "Settings & Devices"
            textSize = if (compactLand) 12f else 13f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.parseColor("#059669"))
            gravity = Gravity.CENTER_VERTICAL
            setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_settings, 0, 0, 0)
            compoundDrawableTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#059669"))
            compoundDrawablePadding = dp(5)
            setPadding(dp(4), if (compactLand) dp(4) else dp(6), 0, if (compactLand) dp(4) else dp(6))
            setOnClickListener { openSettingsDialog() }
        }
        footerRow.addView(peerCountView)
        footerRow.addView(webQrFooterBtn)
        footerRow.addView(settingsBtn)
        bottomWrap.addView(footerRow)
        page.addView(bottomWrap)
        androidx.core.view.ViewCompat.setOnApplyWindowInsetsListener(page) { v, insets ->
            val bars = insets.getInsets(
                androidx.core.view.WindowInsetsCompat.Type.systemBars() or
                    androidx.core.view.WindowInsetsCompat.Type.displayCutout()
            )
            v.setPadding(bars.left, bars.top, bars.right, if (compactLand) dp(8) else bars.bottom)
            insets
        }

        rootPageView = page
        setContentView(page)
        getSystemService(ClipboardManager::class.java)?.addPrimaryClipChangedListener(clipListener)
        worker.execute {
            runCatching {
                Native.request(
                    this,
                    "set_device_name",
                    JSONObject().put("name", localAndroidDeviceName())
                )
            }
        }
        startAutoPinService()
        registerAndroidMdns()
        startTrustSyncLoop()
        worker.execute {
            val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            prefs.all.forEach { (key, value) ->
                if (key.startsWith("peer_ip_") && value is String && value.isNotBlank()) {
                    runCatching {
                        Native.request(
                            this,
                            "set_addr",
                            JSONObject().put("peer", key.removePrefix("peer_ip_")).put("addr", "${value.trim()}:43727")
                        )
                    }
                }
            }
        }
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
        var totalImgBytes = history.sumOf { it.imageBytes?.size ?: 0 }
        var idx = history.lastIndex
        while (totalImgBytes > MAX_HISTORY_IMAGE_BYTES && idx > 0) {
            val sz = history[idx].imageBytes?.size ?: 0
            if (sz > 0) {
                history.removeAt(idx)
                totalImgBytes -= sz
            }
            idx--
        }
        renderHistory()
    }

    private fun showTextDetailDialog(entry: HistoryEntry) {
        val full = entry.fullText ?: entry.preview
        val trimmed = full.trim()
        val isUrl = trimmed.startsWith("http://") || trimmed.startsWith("https://")
        val arrow = if (entry.direction == "in") "↓" else "↑"
        val charsLabel = if (isVietnamese()) "${full.length} ký tự" else "${full.length} chars"
        styledModal(
            if (isVietnamese()) "Chi tiết nội dung" else "Full content",
            null
        ) { content, dialog ->
            content.addView(TextView(this@PhoneActivity).apply {
                text = "$arrow ${entry.kind.uppercase()} · $charsLabel"
                textSize = 12f
                setTextColor(Color.parseColor("#64748B"))
                setPadding(0, 0, 0, dp(10))
            })
            val scroll = ScrollView(this@PhoneActivity).apply {
                background = roundedBg(Color.parseColor("#F1F5F9"), 14)
                setPadding(dp(12), dp(10), dp(12), dp(10))
                val maxH = (resources.displayMetrics.heightPixels * 0.48f).toInt()
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(14) }
                addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
                    if (v.height > maxH) {
                        v.layoutParams = v.layoutParams.apply { height = maxH }
                    }
                }
                addView(TextView(this@PhoneActivity).apply {
                    text = full
                    textSize = 13.5f
                    setTextColor(Color.parseColor("#0F172A"))
                    setTextIsSelectable(true)
                })
            }
            content.addView(scroll)
            val btnRow = LinearLayout(this@PhoneActivity).apply {
                orientation = LinearLayout.HORIZONTAL
            }
            btnRow.addView(pillButton(
                getString(R.string.android_copy),
                gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#3B82F6"), 12),
                Color.WHITE,
                R.drawable.ic_btn_copy
            ) {
                lastSyncedText = full
                getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("ICOPY", full))
                setTransientStatus(getString(R.string.android_done), toast = true)
                dialog.dismiss()
            }.apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    .apply { marginEnd = dp(8) }
            })
            if (isUrl) {
                btnRow.addView(pillButton(
                    if (isVietnamese()) "Mở" else "Open",
                    roundedBg(Color.parseColor("#EFF6FF"), 12),
                    Color.parseColor("#1D4ED8"),
                    R.drawable.ic_btn_open
                ) {
                    runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(trimmed))) }
                    dialog.dismiss()
                }.apply {
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { marginEnd = dp(8) }
                })
            }
            btnRow.addView(pillButton(
                if (isVietnamese()) "Đóng" else "Close",
                roundedBg(Color.parseColor("#F1F5F9"), 12),
                Color.parseColor("#334155"),
                R.drawable.ic_btn_close
            ) { dialog.dismiss() }.apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                )
            })
            content.addView(btnRow)
        }.show()
    }

    private fun showZoomedImage(bytes: ByteArray) {
        val dims = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, dims)
        val opts = BitmapFactory.Options().apply {
            inSampleSize = maxOf(1, maxOf(dims.outWidth, dims.outHeight) / 2048)
        }
        val bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts) ?: return
        val dialog = Dialog(this, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setBackgroundColor(Color.parseColor("#F00F172A"))
            setPadding(dp(8), dp(24), dp(8), dp(20))
        }
        val zoomView = object : ImageView(this) {
            private val m = android.graphics.Matrix()
            private var scale = 1f
            private var tx = 0f
            private var ty = 0f
            private var lastX = 0f
            private var lastY = 0f
            private var prevFocusX = 0f
            private var prevFocusY = 0f
            private var activePointerId = android.view.MotionEvent.INVALID_POINTER_ID
            private var dragging = false
            private var initialized = false

            private fun clampTranslation() {
                if (width <= 0 || height <= 0) return
                if (scale <= 1f) {
                    tx = 0f
                    ty = 0f
                    return
                }
                val bw = bmp.width.toFloat().coerceAtLeast(1f)
                val bh = bmp.height.toFloat().coerceAtLeast(1f)
                val baseScale = minOf(width / bw, height / bh)
                val dispW = bw * baseScale * scale
                val dispH = bh * baseScale * scale
                val maxTx = ((dispW - width) / 2f).coerceAtLeast(0f)
                val maxTy = ((dispH - height) / 2f).coerceAtLeast(0f)
                tx = tx.coerceIn(-maxTx, maxTx)
                ty = ty.coerceIn(-maxTy, maxTy)
            }

            private val scaleDetector = android.view.ScaleGestureDetector(
                context,
                object : android.view.ScaleGestureDetector.SimpleOnScaleGestureListener() {
                    override fun onScaleBegin(detector: android.view.ScaleGestureDetector): Boolean {
                        prevFocusX = detector.focusX
                        prevFocusY = detector.focusY
                        dragging = false
                        return true
                    }

                    override fun onScale(detector: android.view.ScaleGestureDetector): Boolean {
                        val next = (scale * detector.scaleFactor).coerceIn(1f, 8f)
                        val ratio = next / scale
                        val oldFx = prevFocusX - width / 2f
                        val oldFy = prevFocusY - height / 2f
                        val newFx = detector.focusX - width / 2f
                        val newFy = detector.focusY - height / 2f
                        tx = newFx - (oldFx - tx) * ratio
                        ty = newFy - (oldFy - ty) * ratio
                        prevFocusX = detector.focusX
                        prevFocusY = detector.focusY
                        scale = next
                        if (scale <= 1.01f) { scale = 1f; tx = 0f; ty = 0f }
                        clampTranslation()
                        updateMatrix()
                        return true
                    }
                }
            )

            private val gestureDetector = android.view.GestureDetector(
                context,
                object : android.view.GestureDetector.SimpleOnGestureListener() {
                    override fun onDoubleTap(e: android.view.MotionEvent): Boolean {
                        if (scale > 1.1f) {
                            scale = 1f; tx = 0f; ty = 0f
                        } else {
                            val next = 2.6f
                            val fx = e.x - width / 2f
                            val fy = e.y - height / 2f
                            tx = fx - (fx - tx) * (next / scale)
                            ty = fy - (fy - ty) * (next / scale)
                            scale = next
                            clampTranslation()
                        }
                        updateMatrix()
                        return true
                    }
                }
            )

            init {
                scaleType = ScaleType.MATRIX
                setImageBitmap(bmp)
            }

            override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
                super.onSizeChanged(w, h, oldw, oldh)
                initialized = false
                clampTranslation()
                updateMatrix()
            }

            private fun updateMatrix() {
                if (width <= 0 || height <= 0) return
                val bw = bmp.width.toFloat().coerceAtLeast(1f)
                val bh = bmp.height.toFloat().coerceAtLeast(1f)
                val baseScale = minOf(width / bw, height / bh)
                val baseDx = (width - bw * baseScale) / 2f
                val baseDy = (height - bh * baseScale) / 2f
                m.reset()
                m.postScale(baseScale, baseScale)
                m.postTranslate(baseDx, baseDy)
                if (scale > 1f) {
                    m.postScale(scale, scale, width / 2f, height / 2f)
                    m.postTranslate(tx, ty)
                }
                imageMatrix = m
                initialized = true
            }

            override fun onTouchEvent(event: android.view.MotionEvent): Boolean {
                if (!initialized) updateMatrix()
                scaleDetector.onTouchEvent(event)
                gestureDetector.onTouchEvent(event)
                when (event.actionMasked) {
                    android.view.MotionEvent.ACTION_DOWN -> {
                        activePointerId = event.getPointerId(0)
                        lastX = event.x
                        lastY = event.y
                        dragging = true
                    }
                    android.view.MotionEvent.ACTION_POINTER_DOWN -> {
                        dragging = false
                    }
                    android.view.MotionEvent.ACTION_MOVE -> {
                        if (dragging && !scaleDetector.isInProgress && scale > 1f && event.pointerCount == 1) {
                            val idx = event.findPointerIndex(activePointerId)
                            if (idx >= 0) {
                                val x = event.getX(idx)
                                val y = event.getY(idx)
                                tx += x - lastX
                                ty += y - lastY
                                lastX = x
                                lastY = y
                                clampTranslation()
                                updateMatrix()
                            }
                        }
                    }
                    android.view.MotionEvent.ACTION_POINTER_UP -> {
                        val upIdx = event.actionIndex
                        val upId = event.getPointerId(upIdx)
                        if (event.pointerCount == 2) {
                            val remIdx = if (upIdx == 0) 1 else 0
                            activePointerId = event.getPointerId(remIdx)
                            lastX = event.getX(remIdx)
                            lastY = event.getY(remIdx)
                            dragging = true
                        } else if (upId == activePointerId) {
                            val newIdx = if (upIdx == 0) 1 else 0
                            activePointerId = event.getPointerId(newIdx)
                            lastX = event.getX(newIdx)
                            lastY = event.getY(newIdx)
                        }
                    }
                    android.view.MotionEvent.ACTION_UP, android.view.MotionEvent.ACTION_CANCEL -> {
                        activePointerId = android.view.MotionEvent.INVALID_POINTER_ID
                        dragging = false
                    }
                }
                return true
            }
        }.apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
        }
        val hint = TextView(this).apply {
            text = if (isVietnamese()) "Chụm 2 ngón hoặc chạm đúp để phóng to · Kéo để xem từng góc"
                   else "Pinch or double-tap to zoom · Drag to pan"
            textSize = 12f
            setTextColor(Color.parseColor("#CBD5E1"))
            gravity = Gravity.CENTER
            setPadding(dp(8), dp(10), dp(8), dp(10))
        }
        val closeBtn = pillButton(
            getString(R.string.android_close),
            roundedBg(Color.parseColor("#1E293B"), 99, Color.parseColor("#475569")),
            Color.WHITE,
            R.drawable.ic_btn_close
        ) { dialog.dismiss() }.apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
        container.addView(zoomView)
        container.addView(hint)
        container.addView(closeBtn)
        dialog.setContentView(container)
        dialog.show()
    }

    private fun showVideoPlayerDialog(filePath: String) {
        val file = File(filePath)
        if (!file.exists()) {
            showToast(if (isVietnamese()) "Không tìm thấy file video." else "Video file not found.")
            return
        }
        val dialog = Dialog(this, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#0B1120"))
            setPadding(dp(12), dp(28), dp(12), dp(18))
        }

        // Top bar: filename + Share + Close
        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(4), 0, dp(4), dp(10))
        }
        val titleTv = TextView(this).apply {
            text = file.name
            textSize = 14f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.WHITE)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.MIDDLE
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        topBar.addView(titleTv)
        topBar.addView(pillButton(
            if (isVietnamese()) "Chia sẻ" else "Share",
            gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#1D4ED8"), 99),
            Color.WHITE,
            R.drawable.ic_btn_share
        ) {
            runCatching {
                val uri = FileProvider.getUriForFile(this, "$packageName.images", file)
                val share = Intent(Intent.ACTION_SEND).apply {
                    type = "video/*"
                    putExtra(Intent.EXTRA_STREAM, uri)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                startActivity(Intent.createChooser(share, "ICOPY Video"))
            }
        }.apply {
            minimumHeight = dp(36)
            setPadding(dp(12), dp(6), dp(12), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginStart = dp(8); marginEnd = dp(8) }
        })

        var mediaPlayerRef: android.media.MediaPlayer? = null
        var isMuted = false
        var speedIdx = 0
        val speeds = floatArrayOf(1.0f, 1.5f, 2.0f)
        var userSeeking = false
        val uiHandler = android.os.Handler(android.os.Looper.getMainLooper())
        var progressTicker: Runnable? = null

        fun fmtMs(ms: Int): String {
            val totalSec = (ms.coerceAtLeast(0)) / 1000
            val m = totalSec / 60
            val s = totalSec % 60
            return String.format("%02d:%02d", m, s)
        }

        // Video stage (centered inside FrameLayout)
        val stage = android.widget.FrameLayout(this).apply {
            layoutParams = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f)
        }
        val videoView = android.widget.VideoView(this).apply {
            layoutParams = android.widget.FrameLayout.LayoutParams(
                android.widget.FrameLayout.LayoutParams.MATCH_PARENT,
                android.widget.FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER
            )
            setVideoPath(file.absolutePath)
        }
        stage.addView(videoView)

        val closeBtn = pillButton(
            getString(R.string.android_close),
            roundedBg(Color.parseColor("#1E293B"), 99, Color.parseColor("#475569")),
            Color.WHITE,
            R.drawable.ic_btn_close
        ) {
            progressTicker?.let { uiHandler.removeCallbacks(it) }
            runCatching { videoView.stopPlayback() }
            dialog.dismiss()
        }.apply {
            minimumHeight = dp(36)
            setPadding(dp(12), dp(6), dp(12), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
        topBar.addView(closeBtn)

        // Bottom control panel (SeekBar + timestamps + -10s / Play-Pause / +10s / Mute / Speed)
        val controlsCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg(Color.parseColor("#162033"), 18, Color.parseColor("#334155"))
            setPadding(dp(14), dp(12), dp(14), dp(12))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(10) }
        }

        val timeRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val curTimeTv = TextView(this).apply {
            text = "00:00"
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#E2E8F0"))
        }
        val totTimeTv = TextView(this).apply {
            text = "00:00"
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Color.parseColor("#94A3B8"))
        }
        val seekBar = android.widget.SeekBar(this).apply {
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginStart = dp(8)
                marginEnd = dp(8)
            }
            progressTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#3B82F6"))
            thumbTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#10B981"))
            progressBackgroundTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#334155"))
            setOnSeekBarChangeListener(object : android.widget.SeekBar.OnSeekBarChangeListener {
                override fun onProgressChanged(sb: android.widget.SeekBar?, progress: Int, fromUser: Boolean) {
                    if (fromUser) {
                        curTimeTv.text = fmtMs(progress)
                    }
                }
                override fun onStartTrackingTouch(sb: android.widget.SeekBar?) {
                    userSeeking = true
                }
                override fun onStopTrackingTouch(sb: android.widget.SeekBar?) {
                    userSeeking = false
                    sb?.progress?.let { pos -> runCatching { videoView.seekTo(pos) } }
                }
            })
        }
        timeRow.addView(curTimeTv)
        timeRow.addView(seekBar)
        timeRow.addView(totTimeTv)

        val btnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            setPadding(0, dp(10), 0, 0)
        }

        fun ctrlBtn(label: String, bgColor: Int, textColor: Int = Color.WHITE, onClick: () -> Unit): TextView {
            return TextView(this).apply {
                text = label
                textSize = 13f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(textColor)
                gravity = Gravity.CENTER
                background = roundedBg(bgColor, 99)
                setPadding(dp(12), dp(8), dp(12), dp(8))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { marginStart = dp(4); marginEnd = dp(4) }
                setOnClickListener { onClick() }
            }
        }

        lateinit var playPauseBtn: TextView
        fun syncPlayLabel() {
            playPauseBtn.text = if (videoView.isPlaying) {
                if (isVietnamese()) "⏸ Tạm dừng" else "⏸ Pause"
            } else {
                if (isVietnamese()) "▶ Phát" else "▶ Play"
            }
        }

        val rwBtn = ctrlBtn("⏪ -10s", Color.parseColor("#1E293B")) {
            val next = (videoView.currentPosition - 10_000).coerceAtLeast(0)
            videoView.seekTo(next)
            seekBar.progress = next
            curTimeTv.text = fmtMs(next)
        }
        playPauseBtn = ctrlBtn(if (isVietnamese()) "⏸ Tạm dừng" else "⏸ Pause", Color.parseColor("#2563EB")) {
            if (videoView.isPlaying) videoView.pause() else videoView.start()
            syncPlayLabel()
        }.apply {
            background = gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 99)
            setPadding(dp(16), dp(9), dp(16), dp(9))
        }
        val ffBtn = ctrlBtn("+10s ⏩", Color.parseColor("#1E293B")) {
            val dur = videoView.duration.coerceAtLeast(0)
            val next = (videoView.currentPosition + 10_000).coerceAtMost(dur)
            videoView.seekTo(next)
            seekBar.progress = next
            curTimeTv.text = fmtMs(next)
        }
        lateinit var muteBtn: TextView
        muteBtn = ctrlBtn("🔊", Color.parseColor("#1E293B")) {
            isMuted = !isMuted
            val vol = if (isMuted) 0f else 1f
            runCatching { mediaPlayerRef?.setVolume(vol, vol) }
            muteBtn.text = if (isMuted) "🔇" else "🔊"
        }
        lateinit var speedBtn: TextView
        speedBtn = ctrlBtn("1×", Color.parseColor("#1E293B")) {
            speedIdx = (speedIdx + 1) % speeds.size
            val spd = speeds[speedIdx]
            speedBtn.text = if (spd == 1.0f) "1×" else if (spd == 1.5f) "1.5×" else "2×"
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
                runCatching {
                    mediaPlayerRef?.let { mp ->
                        val wasPlaying = videoView.isPlaying
                        mp.playbackParams = mp.playbackParams.setSpeed(spd)
                        if (!wasPlaying) videoView.pause()
                    }
                }
            }
        }

        btnRow.addView(rwBtn)
        btnRow.addView(playPauseBtn)
        btnRow.addView(ffBtn)
        btnRow.addView(muteBtn)
        btnRow.addView(speedBtn)

        controlsCard.addView(timeRow)
        controlsCard.addView(btnRow)

        videoView.setOnClickListener {
            if (videoView.isPlaying) videoView.pause() else videoView.start()
            syncPlayLabel()
        }
        videoView.setOnPreparedListener { mp ->
            mediaPlayerRef = mp
            mp.isLooping = true
            val dur = mp.duration.coerceAtLeast(1)
            seekBar.max = dur
            totTimeTv.text = fmtMs(dur)
            val vol = if (isMuted) 0f else 1f
            runCatching { mp.setVolume(vol, vol) }
            videoView.start()
            syncPlayLabel()
            val ticker = object : Runnable {
                override fun run() {
                    if (!dialog.isShowing) return
                    if (!userSeeking) {
                        val pos = runCatching { videoView.currentPosition }.getOrDefault(0)
                        seekBar.progress = pos
                        curTimeTv.text = fmtMs(pos)
                    }
                    uiHandler.postDelayed(this, 200L)
                }
            }
            progressTicker = ticker
            uiHandler.post(ticker)
        }
        dialog.setOnDismissListener {
            progressTicker?.let { uiHandler.removeCallbacks(it) }
            runCatching { videoView.stopPlayback() }
        }

        container.addView(topBar)
        container.addView(stage)
        container.addView(controlsCard)
        dialog.setContentView(container)
        dialog.show()
    }

    private fun copyImageBytesToClipboard(id: String, bytes: ByteArray) {
        runCatching {
            val extension = when (BitmapFactory.Options().apply {
                inJustDecodeBounds = true
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size, this)
            }.outMimeType) {
                "image/gif" -> "gif"
                "image/jpeg" -> "jpg"
                "image/webp" -> "webp"
                "image/bmp" -> "bmp"
                "image/x-icon", "image/vnd.microsoft.icon" -> "ico"
                else -> when {
                    bytes.size >= 6 && String(bytes, 0, 6, Charsets.US_ASCII).let { it == "GIF87a" || it == "GIF89a" } -> "gif"
                    bytes.size >= 4 && bytes[0] == 0.toByte() && bytes[1] == 0.toByte() && bytes[2] == 1.toByte() && bytes[3] == 0.toByte() -> "ico"
                    bytes.size >= 2 && bytes[0] == 'B'.code.toByte() && bytes[1] == 'M'.code.toByte() -> "bmp"
                    else -> "png"
                }
            }
            val directory = File(cacheDir, "shared").apply { mkdirs() }
            val safeId = id.replace(Regex("[^a-zA-Z0-9_-]"), "_")
            val file = File(directory, "$safeId.$extension").apply { writeBytes(bytes) }
            val uri = FileProvider.getUriForFile(this, "$packageName.images", file)
            lastSyncedText = "uri:$uri"
            getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(ClipData.newUri(contentResolver, "ICOPY", uri))
            setTransientStatus(getString(R.string.android_done), toast = true)
        }.onFailure { status.text = it.message }
    }

    private fun renderHistory() {
        if (::clearAllHistoryBtn.isInitialized) {
            clearAllHistoryBtn.visibility = if (history.isEmpty()) View.GONE else View.VISIBLE
        }
        historyContainer.removeAllViews()
        val compactLand = resources.configuration.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE &&
            resources.configuration.screenHeightDp < 520
        if (compactLand) {
            historyScroll.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
        } else {
            val maxH = if (isWideScreen()) dp(320) else dp(220)
            historyScroll.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                if (history.size >= 4) maxH else LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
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
                        if (entry.kind == "video" && entry.fullText != null) {
                            showVideoPlayerDialog(entry.fullText)
                        } else if (entry.kind == "file" && entry.fullText != null) {
                            openOrShareFile(entry.fullText)
                        } else {
                            entry.imageBytes?.let { bytes -> showZoomedImage(bytes) }
                        }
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

            run {
                row.addView(ImageView(this).apply {
                    setImageResource(R.drawable.ic_btn_eye)
                    imageTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#334155"))
                    contentDescription = if (isVietnamese()) "Xem" else "View"
                    background = roundedBg(Color.parseColor("#E0E7FF"), 10)
                    setPadding(dp(8), dp(8), dp(8), dp(8))
                    layoutParams = LinearLayout.LayoutParams(dp(34), dp(34)).apply { marginStart = dp(6) }
                    setOnClickListener {
                        if (entry.kind == "video" && entry.fullText != null) {
                            showVideoPlayerDialog(entry.fullText)
                        } else if (entry.kind == "file" && entry.fullText != null) {
                            openOrShareFile(entry.fullText)
                        } else if (entry.imageBytes != null) {
                            showZoomedImage(entry.imageBytes)
                        } else {
                            showTextDetailDialog(entry)
                        }
                    }
                })
                row.addView(ImageView(this).apply {
                    setImageResource(R.drawable.ic_btn_copy)
                    imageTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#2563EB"))
                    contentDescription = getString(R.string.android_copy)
                    background = roundedBg(Color.WHITE, 10)
                    setPadding(dp(8), dp(8), dp(8), dp(8))
                    layoutParams = LinearLayout.LayoutParams(dp(34), dp(34)).apply { marginStart = dp(6) }
                    setOnClickListener {
                        if ((entry.kind == "video" || entry.kind == "file") && entry.fullText != null) {
                            runCatching {
                                val uri = FileProvider.getUriForFile(this@PhoneActivity, "$packageName.images", File(entry.fullText))
                                lastSyncedText = "uri:$uri"
                                getSystemService(ClipboardManager::class.java)
                                    .setPrimaryClip(ClipData.newUri(contentResolver, "ICOPY", uri))
                                setTransientStatus(getString(R.string.android_done), toast = true)
                            }.onFailure { status.text = it.message }
                        } else if (entry.imageBytes != null) {
                            copyImageBytesToClipboard(entry.id, entry.imageBytes)
                        } else {
                            val txt = entry.fullText ?: entry.preview
                            lastSyncedText = txt
                            getSystemService(ClipboardManager::class.java)
                                .setPrimaryClip(ClipData.newPlainText("ICOPY", txt))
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
            val auth = runCatching { Native.request(this, "auth_state") as? JSONObject }.getOrNull()
            runOnUiThread {
                if (!isFinishing && !isDestroyed && ::peerCountView.isInitialized) {
                    val onlineCloud = auth?.optJSONArray("online_devices")?.length()?.let { maxOf(0, it - 1) } ?: 0
                    val base = if (count == 0) {
                        if (isVietnamese()) "Chưa ghép thiết bị" else "No devices paired"
                    } else {
                        if (isVietnamese()) "Đã ghép $count thiết bị" else "$count device(s) paired"
                    }
                    peerCountView.text = if (onlineCloud > 0) "$base · $onlineCloud Cloud" else base
                }
                if (!isFinishing && !isDestroyed && ::accountChip.isInitialized) {
                    lastAuthState = auth
                    val configured = auth?.optBoolean("configured", false) == true
                    if (!configured) {
                        accountChip.visibility = View.GONE
                    } else {
                        accountChip.visibility = View.VISIBLE
                        val signedIn = auth?.optBoolean("signed_in", false) == true
                        val relay = auth?.optString("relay_status", "") ?: ""
                        if (!signedIn) {
                            accountChip.text = if (isVietnamese()) "Đăng nhập" else "Sign in"
                            accountChip.background = roundedBg(Color.WHITE, 99, Color.parseColor("#DDE5F0"))
                            val c = Color.parseColor("#0F172A")
                            accountChip.setTextColor(c)
                            accountChip.setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_user, 0, 0, 0)
                            accountChip.compoundDrawableTintList = android.content.res.ColorStateList.valueOf(c)
                        } else {
                            val connected = relay == "connected"
                            accountChip.text = if (connected) "Cloud" else "Cloud..."
                            accountChip.background = roundedBg(
                                Color.parseColor(if (connected) "#ECFDF5" else "#EFF6FF"),
                                99,
                                Color.parseColor(if (connected) "#10B981" else "#93C5FD")
                            )
                            val c = Color.parseColor(if (connected) "#047857" else "#1D4ED8")
                            accountChip.setTextColor(c)
                            accountChip.setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_cloud, 0, 0, 0)
                            accountChip.compoundDrawableTintList = android.content.res.ColorStateList.valueOf(c)
                        }
                    }
                }
            }
        }
    }

    private fun openAccountModal() {
        val auth = lastAuthState ?: JSONObject()
        val signedIn = auth.optBoolean("signed_in", false)
        val serverUrl = auth.optString("server_url", "").trimEnd('/')
        val vi = isVietnamese()
        if (!signedIn) {
            styledModal(if (vi) "Đăng nhập ICOPY" else "Sign in to ICOPY") { body, dlg ->
                // Header matching iOS AccountSheetView
                val headerBox = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    gravity = Gravity.CENTER_HORIZONTAL
                    setPadding(0, 0, 0, dp(12))
                }
                val iconBadge = android.widget.ImageView(this).apply {
                    setImageResource(R.drawable.ic_chip_link)
                    imageTintList = android.content.res.ColorStateList.valueOf(Color.WHITE)
                    setPadding(dp(14), dp(14), dp(14), dp(14))
                    background = gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 16)
                    layoutParams = LinearLayout.LayoutParams(dp(54), dp(54)).apply { bottomMargin = dp(10) }
                }
                headerBox.addView(iconBadge)
                headerBox.addView(TextView(this).apply {
                    text = if (vi) "Tự động ghép thiết bị cùng tài khoản và đồng bộ xuyên mạng LAN."
                    else "Auto-pair devices on the same account and sync across networks."
                    textSize = 13f
                    gravity = Gravity.CENTER
                    setTextColor(Color.parseColor("#64748B"))
                    setPadding(dp(8), 0, dp(8), dp(10))
                })
                val badgeRow = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER
                }
                listOf(
                    "E2EE",
                    "Auto-Pair",
                    if (vi) "Không lưu lịch sử" else "Zero History"
                ).forEachIndexed { idx, txt ->
                    badgeRow.addView(TextView(this).apply {
                        text = txt
                        textSize = 11f
                        typeface = Typeface.DEFAULT_BOLD
                        setTextColor(Color.parseColor("#0F172A"))
                        background = roundedBg(Color.parseColor("#F8FAFC"), 99, Color.parseColor("#E2E8F0"))
                        setPadding(dp(10), dp(4), dp(10), dp(4))
                        layoutParams = LinearLayout.LayoutParams(
                            LinearLayout.LayoutParams.WRAP_CONTENT,
                            LinearLayout.LayoutParams.WRAP_CONTENT
                        ).apply { if (idx > 0) marginStart = dp(6) }
                    })
                }
                headerBox.addView(badgeRow)
                body.addView(headerBox)

                // Segmented Login / Register switcher
                var isRegisterMode = false
                lateinit var tabLogin: TextView
                lateinit var tabReg: TextView
                lateinit var submitBtn: LinearLayout

                fun updateAuthModeUi() {
                    fun styleTab(tv: TextView, active: Boolean) {
                        tv.background = if (active) roundedBg(Color.WHITE, 10) else null
                        tv.setTextColor(Color.parseColor(if (active) "#2563EB" else "#64748B"))
                        tv.typeface = if (active) Typeface.DEFAULT_BOLD else Typeface.DEFAULT
                    }
                    styleTab(tabLogin, !isRegisterMode)
                    styleTab(tabReg, isRegisterMode)
                    (submitBtn.getChildAt(0) as? android.widget.ImageView)?.setImageResource(
                        if (isRegisterMode) R.drawable.ic_btn_register else R.drawable.ic_btn_login
                    )
                    (submitBtn.getChildAt(1) as? TextView)?.text = if (isRegisterMode) {
                        if (vi) "Tạo tài khoản & Đồng bộ" else "Create Account & Sync"
                    } else {
                        if (vi) "Đăng nhập & Đồng bộ" else "Sign in & Sync"
                    }
                }

                val segWrap = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    background = roundedBg(Color.parseColor("#F1F5F9"), 13)
                    setPadding(dp(4), dp(4), dp(4), dp(4))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(12) }
                }
                tabLogin = TextView(this).apply {
                    text = if (vi) "Đăng nhập" else "Sign in"
                    textSize = 13.5f
                    gravity = Gravity.CENTER
                    setPadding(dp(10), dp(9), dp(10), dp(9))
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    setOnClickListener { isRegisterMode = false; updateAuthModeUi() }
                }
                tabReg = TextView(this).apply {
                    text = if (vi) "Đăng ký" else "Register"
                    textSize = 13.5f
                    gravity = Gravity.CENTER
                    setPadding(dp(10), dp(9), dp(10), dp(9))
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    setOnClickListener { isRegisterMode = true; updateAuthModeUi() }
                }
                segWrap.addView(tabLogin)
                segWrap.addView(tabReg)
                body.addView(segWrap)

                val emailInput = EditText(this).apply {
                    hint = if (vi) "Email" else "Email"
                    inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
                    background = roundedBg(Color.parseColor("#F8FAFC"), 12, Color.parseColor("#E2E8F0"))
                    setPadding(dp(14), dp(12), dp(14), dp(12))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(10) }
                }
                val passInput = EditText(this).apply {
                    hint = if (vi) "Mật khẩu (tối thiểu 8 ký tự)" else "Password (min 8 chars)"
                    inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD
                    background = roundedBg(Color.parseColor("#F8FAFC"), 12, Color.parseColor("#E2E8F0"))
                    setPadding(dp(14), dp(12), dp(14), dp(12))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(14) }
                }
                body.addView(emailInput)
                body.addView(passInput)

                submitBtn = pillButton(
                    if (vi) "Đăng nhập & Đồng bộ" else "Sign in & Sync",
                    gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 13),
                    Color.WHITE,
                    R.drawable.ic_btn_login
                ) {
                    val email = emailInput.text.toString().trim()
                    val pass = passInput.text.toString()
                    if (email.isEmpty() || pass.isEmpty()) {
                        showToast(if (vi) "Vui lòng nhập đầy đủ email và mật khẩu." else "Please enter both email and password.")
                        return@pillButton
                    }
                    val cmd = if (isRegisterMode) "auth_register" else "auth_password_login"
                    task(cmd, JSONObject().put("email", email).put("password", pass)) {
                        dlg.dismiss()
                        refreshPeerCount()
                        showToast(if (vi) "Đăng nhập thành công!" else "Signed in!")
                    }
                }.apply {
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(10) }
                }
                updateAuthModeUi()
                body.addView(submitBtn)

                // Guest / LAN-only option matching iOS
                body.addView(TextView(this).apply {
                    text = if (vi) "Tiếp tục không cần đăng nhập (Chỉ LAN)" else "Continue without signing in (LAN only)"
                    textSize = 13f
                    typeface = Typeface.DEFAULT_BOLD
                    gravity = Gravity.CENTER
                    setTextColor(Color.parseColor("#64748B"))
                    setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_wifi, 0, 0, 0)
                    compoundDrawableTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#64748B"))
                    compoundDrawablePadding = dp(6)
                    setPadding(dp(8), dp(6), dp(8), dp(6))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { gravity = Gravity.CENTER_HORIZONTAL }
                    setOnClickListener { dlg.dismiss() }
                })

                if (serverUrl.isNotEmpty()) {
                    val linksRow = LinearLayout(this).apply {
                        orientation = LinearLayout.HORIZONTAL
                        gravity = Gravity.CENTER
                        setPadding(0, dp(4), 0, 0)
                    }
                    fun addLegalLink(label: String, path: String) {
                        linksRow.addView(TextView(this).apply {
                            text = label
                            textSize = 12f
                            setTextColor(Color.parseColor("#2563EB"))
                            setPadding(dp(10), dp(4), dp(10), dp(4))
                            setOnClickListener {
                                runCatching {
                                    startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("$serverUrl$path")))
                                }
                            }
                        })
                    }
                    addLegalLink(if (vi) "Chính sách bảo mật" else "Privacy Policy", "/privacy")
                    addLegalLink(if (vi) "Điều khoản" else "Terms", "/terms")
                    body.addView(linksRow)
                }
            }
        } else {
            val email = auth.optString("email", "ICOPY User")
            val relay = auth.optString("relay_status", "disabled")
            val syncMode = auth.optString("sync_mode", "auto")
            val connected = relay == "connected"
            styledModal(if (vi) "Tài khoản Cloud" else "Cloud Account") { body, dlg ->
                // 1. User Info Card matching iOS manageAccountView
                val userCard = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = roundedBg(Color.parseColor("#F8FAFC"), 18, Color.parseColor("#E2E8F0"))
                    setPadding(dp(14), dp(14), dp(14), dp(14))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(12) }
                }
                val avatar = android.widget.ImageView(this).apply {
                    setImageResource(R.drawable.ic_btn_user)
                    imageTintList = android.content.res.ColorStateList.valueOf(Color.WHITE)
                    setPadding(dp(10), dp(10), dp(10), dp(10))
                    background = gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 99)
                    layoutParams = LinearLayout.LayoutParams(dp(42), dp(42)).apply { marginEnd = dp(12) }
                }
                userCard.addView(avatar)
                val infoCol = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                        .apply { marginEnd = dp(8) }
                }
                infoCol.addView(TextView(this).apply {
                    text = email
                    textSize = 14.5f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#0F172A"))
                    maxLines = 1
                    ellipsize = TextUtils.TruncateAt.END
                })
                infoCol.addView(TextView(this).apply {
                    text = if (connected) {
                        if (vi) "● Cloud E2EE đã kết nối" else "● Cloud E2EE connected"
                    } else {
                        if (vi) "● Đang kết nối Cloud..." else "● Connecting to Cloud..."
                    }
                    textSize = 12f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor(if (connected) "#059669" else "#D97706"))
                    setPadding(0, dp(2), 0, 0)
                })
                userCard.addView(infoCol)
                userCard.addView(TextView(this).apply {
                    text = if (vi) "Đồng bộ" else "Sync"
                    textSize = 12.5f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#2563EB"))
                    gravity = Gravity.CENTER
                    setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_sync, 0, 0, 0)
                    compoundDrawableTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#2563EB"))
                    compoundDrawablePadding = dp(5)
                    background = roundedBg(Color.parseColor("#EFF6FF"), 99, Color.parseColor("#BFDBFE"))
                    setPadding(dp(11), dp(7), dp(11), dp(7))
                    setOnClickListener {
                        task("auth_sync_devices") {
                            refreshPeerCount()
                            showToast(if (vi) "Đã đồng bộ thiết bị!" else "Devices synced!")
                        }
                    }
                })
                body.addView(userCard)

                // 2. Sync Mode Selector Card (3-column horizontal segmented bar like iOS)
                val modeCard = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    background = roundedBg(Color.parseColor("#F8FAFC"), 18, Color.parseColor("#E2E8F0"))
                    setPadding(dp(14), dp(12), dp(14), dp(14))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(12) }
                }
                modeCard.addView(TextView(this).apply {
                    text = if (vi) "CHẾ ĐỘ ĐỒNG BỘ" else "SYNC MODE"
                    textSize = 11f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#64748B"))
                    setPadding(0, 0, 0, dp(8))
                })
                val modeSeg = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    background = roundedBg(Color.parseColor("#EEF2F6"), 13)
                    setPadding(dp(4), dp(4), dp(4), dp(4))
                }
                val modes = listOf(
                    Triple("auto", if (vi) "Tự động" else "Auto", R.drawable.ic_btn_sync),
                    Triple("lan_only", if (vi) "Chỉ LAN" else "LAN Only", R.drawable.ic_btn_wifi),
                    Triple("cloud_only", if (vi) "Chỉ Cloud" else "Cloud Only", R.drawable.ic_btn_cloud),
                )
                modes.forEachIndexed { idx, (code, label, iconRes) ->
                    val active = syncMode == code
                    val accent = Color.parseColor(if (active) "#2563EB" else "#64748B")
                    val item = LinearLayout(this).apply {
                        orientation = LinearLayout.VERTICAL
                        gravity = Gravity.CENTER
                        background = if (active) roundedBg(Color.WHITE, 10, Color.parseColor("#93C5FD")) else null
                        setPadding(dp(6), dp(9), dp(6), dp(9))
                        layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                            if (idx > 0) marginStart = dp(4)
                        }
                        addView(android.widget.ImageView(this@PhoneActivity).apply {
                            setImageResource(iconRes)
                            imageTintList = android.content.res.ColorStateList.valueOf(accent)
                            layoutParams = LinearLayout.LayoutParams(dp(18), dp(18)).apply { bottomMargin = dp(4) }
                        })
                        addView(TextView(this@PhoneActivity).apply {
                            text = label
                            textSize = 12f
                            typeface = Typeface.DEFAULT_BOLD
                            setTextColor(accent)
                            gravity = Gravity.CENTER
                        })
                        setOnClickListener {
                            task("auth_set_sync_mode", JSONObject().put("sync_mode", code)) {
                                dlg.dismiss()
                                refreshPeerCount()
                                showToast(label)
                            }
                        }
                    }
                    modeSeg.addView(item)
                }
                modeCard.addView(modeSeg)
                body.addView(modeCard)

                // 3. Sign Out full-width card button
                body.addView(pillButton(
                    if (vi) "Đăng xuất" else "Sign out",
                    roundedBg(Color.WHITE, 14, Color.parseColor("#E2E8F0")),
                    Color.parseColor("#0F172A"),
                    R.drawable.ic_btn_logout
                ) {
                    task("auth_logout") {
                        dlg.dismiss()
                        refreshPeerCount()
                        showToast(if (vi) "Đã đăng xuất" else "Signed out")
                    }
                }.apply {
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(12) }
                })

                // 4. Collapsible Delete Account (matches iOS DisclosureGroup)
                val dangerCard = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    background = roundedBg(Color.parseColor("#FFF1F2"), 16, Color.parseColor("#FECDD3"))
                    setPadding(dp(14), dp(12), dp(14), dp(12))
                }
                val dangerInner = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    visibility = View.GONE
                    setPadding(0, dp(10), 0, 0)
                }
                val dangerToggle = TextView(this).apply {
                    text = if (vi) "Xóa tài khoản vĩnh viễn" else "Delete account permanently"
                    textSize = 13.5f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#E11D48"))
                    gravity = Gravity.CENTER_VERTICAL
                    setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_btn_trash, 0, 0, 0)
                    compoundDrawableTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#E11D48"))
                    compoundDrawablePadding = dp(8)
                    setOnClickListener {
                        dangerInner.visibility = if (dangerInner.visibility == View.VISIBLE) View.GONE else View.VISIBLE
                    }
                }
                dangerInner.addView(TextView(this).apply {
                    text = if (vi) "Nhập DELETE để xác nhận xóa toàn bộ dữ liệu tài khoản trên máy chủ."
                    else "Type DELETE to confirm permanent deletion of your account data."
                    textSize = 12f
                    setTextColor(Color.parseColor("#BE123C"))
                    setPadding(0, 0, 0, dp(8))
                })
                val deleteInput = EditText(this).apply {
                    hint = "DELETE"
                    background = roundedBg(Color.WHITE, 10, Color.parseColor("#FDA4AF"))
                    setPadding(dp(12), dp(10), dp(12), dp(10))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(10) }
                }
                dangerInner.addView(deleteInput)
                dangerInner.addView(pillButton(
                    if (vi) "Xác nhận xóa vĩnh viễn" else "Confirm Permanent Deletion",
                    roundedBg(Color.parseColor("#E11D48"), 12),
                    Color.WHITE,
                    R.drawable.ic_btn_trash
                ) {
                    if (deleteInput.text.toString().trim().uppercase() != "DELETE") {
                        showToast(if (vi) "Vui lòng nhập chính xác DELETE" else "Please type DELETE to confirm")
                        return@pillButton
                    }
                    task("delete_account") {
                        dlg.dismiss()
                        refreshPeerCount()
                        showToast(if (vi) "Đã xóa tài khoản" else "Account deleted")
                    }
                })
                dangerCard.addView(dangerToggle)
                dangerCard.addView(dangerInner)
                body.addView(dangerCard)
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
        val scrollBody = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        build(scrollBody, dialog)
        val modalScroll = ScrollView(this).apply {
            val maxH = (resources.displayMetrics.heightPixels * 0.72f).toInt()
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
            addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
                if (v.height > maxH) {
                    v.layoutParams = v.layoutParams.apply { height = maxH }
                }
            }
            addView(scrollBody)
        }
        card.addView(modalScroll)

        val outer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(16))
            addView(card)
        }
        dialog.setContentView(outer)
        dialog.window?.apply {
            setBackgroundDrawable(android.graphics.drawable.ColorDrawable(Color.TRANSPARENT))
            setDimAmount(0.46f)
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
                addFlags(android.view.WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
                attributes = attributes.apply { blurBehindRadius = dp(18) }
            }
            val maxDialogW = minOf(resources.displayMetrics.widthPixels, dp(460))
            setLayout(
                maxDialogW,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
            setGravity(Gravity.CENTER)
        }
        openModalBlurCount++
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
            rootPageView?.setRenderEffect(
                android.graphics.RenderEffect.createBlurEffect(
                    18f,
                    18f,
                    android.graphics.Shader.TileMode.CLAMP
                )
            )
        }
        dialog.setOnDismissListener {
            openModalBlurCount = maxOf(0, openModalBlurCount - 1)
            if (openModalBlurCount == 0 && android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
                rootPageView?.setRenderEffect(null)
            }
            onDismiss?.invoke()
        }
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

    @Volatile private var localHotspotReservation: android.net.wifi.WifiManager.LocalOnlyHotspotReservation? = null
    @Volatile private var localHotspotSsid: String = ""
    @Volatile private var localHotspotPass: String = ""
    @Volatile private var localHotspotStarting: Boolean = false
    private var activeHotspotDialog: android.app.Dialog? = null

    private fun openSettingsDialog() {
        styledModal(if (isVietnamese()) "Cài đặt & Kết nối" else "Settings & Devices") { body, dialog ->
            body.addView(settingsRow(
                if (isVietnamese()) "Phát Wi-Fi Trực tiếp (QR)" else "Direct Wi-Fi Hotspot (QR)",
                if (isVietnamese()) "Không cần Router · Không tốn 4G · Quét QR nối thẳng" else "No router · Zero 4G data · Scan QR to connect",
                R.drawable.ic_btn_wifi,
                Color.parseColor("#EFF6FF"),
                Color.parseColor("#2563EB")
            ) {
                dialog.dismiss()
                openDirectHotspotDialog()
            })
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
                if (isVietnamese()) "Quét mã QR ghép nối" else "Scan Pairing QR Code",
                if (isVietnamese()) "Mở camera quét mã QR từ thiết bị khác để ghép nhanh" else "Scan a pairing QR code from another device",
                R.drawable.ic_btn_wifi,
                Color.parseColor("#EFF6FF"),
            ) {
                dialog.dismiss()
                launchPairingQrScanner()
            })
            body.addView(settingsRow(
                if (isVietnamese()) "Hiện mã QR & PIN 6 số" else "Show QR Code & 6-Digit PIN",
                if (isVietnamese()) "Hiện mã QR và PIN cho thiết bị khác quét hoặc nhập" else "Show QR code and PIN for another device to scan",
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
                    notifyPeerRevoke(peer)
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
                    val bytes = prepareImageBytesForSend(uri)
                        ?: error(getString(R.string.android_cannot_read_image))
                    val peers = Native.request(this, "peers") as JSONArray
                    val encoded = Base64.encodeToString(bytes, Base64.NO_WRAP)
                    var sent = 0
                    var lastErr: Throwable? = null
                    for (i in 0 until peers.length()) {
                        val peer = peers.getString(i)
                        runCatching {
                            Native.request(this, "send", JSONObject().put("peer", peer).put("image", encoded))
                        }.onSuccess { sent++ }.onFailure { lastErr = it }
                    }
                    if (peers.length() > 0 && sent == 0 && lastErr != null) throw lastErr!!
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
                var lastErr: Throwable? = null
                for (i in 0 until peers.length()) {
                    val peer = peers.getString(i)
                    runCatching {
                        Native.request(this, "send", JSONObject().put("peer", peer).put("text", text))
                    }.onSuccess { sent++ }.onFailure { lastErr = it }
                }
                if (peers.length() > 0 && sent == 0 && lastErr != null) throw lastErr!!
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

    private fun renderQrBitmapFromSvg(svg: String): Bitmap? {
        val mView = Regex("""viewBox="0 0 (\d+) (\d+)"""").find(svg) ?: return null
        val grid = mView.groupValues[1].toIntOrNull() ?: return null
        if (grid <= 0) return null
        val scale = (420 / grid).coerceAtLeast(6)
        val dim = grid * scale
        val bmp = Bitmap.createBitmap(dim, dim, Bitmap.Config.ARGB_8888)
        val canvas = android.graphics.Canvas(bmp)
        canvas.drawColor(Color.WHITE)
        val paint = android.graphics.Paint().apply {
            color = Color.parseColor("#0F172A")
            style = android.graphics.Paint.Style.FILL
            isAntiAlias = false
        }
        val cellRe = Regex("""M(\d+) (\d+)h1v1h-1z""")
        for (match in cellRe.findAll(svg)) {
            val x = match.groupValues[1].toIntOrNull() ?: continue
            val y = match.groupValues[2].toIntOrNull() ?: continue
            canvas.drawRect(
                (x * scale).toFloat(),
                (y * scale).toFloat(),
                ((x + 1) * scale).toFloat(),
                ((y + 1) * scale).toFloat(),
                paint
            )
        }
        return bmp
    }

    private fun escapeWifiQr(v: String): String =
        v.replace("\\", "\\\\").replace(";", "\\;").replace(",", "\\,").replace(":", "\\:")

    private fun openDirectHotspotDialog() {
        if (android.os.Build.VERSION.SDK_INT < android.os.Build.VERSION_CODES.O) {
            showToast(if (isVietnamese()) "Cần Android 8 trở lên." else "Requires Android 8 or higher.")
            return
        }
        val perm = if (android.os.Build.VERSION.SDK_INT >= 33) {
            "android.permission.NEARBY_WIFI_DEVICES"
        } else {
            android.Manifest.permission.ACCESS_FINE_LOCATION
        }
        if (checkSelfPermission(perm) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(perm), 43731)
            showToast(if (isVietnamese()) "Hãy cấp quyền Wi-Fi gần đây rồi bấm lại." else "Grant Nearby Wi-Fi permission and tap again.")
            return
        }
        if (localHotspotReservation != null && localHotspotSsid.isNotEmpty()) {
            showDirectHotspotQrModal(localHotspotSsid, localHotspotPass)
            return
        }
        if (localHotspotStarting) {
            showToast(if (isVietnamese()) "Đang bật điểm phát Wi-Fi cục bộ, vui lòng đợi..." else "Starting Local-Only Hotspot, please wait...")
            return
        }
        val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? android.net.wifi.WifiManager
        if (wifi == null) {
            showToast(if (isVietnamese()) "Không hỗ trợ Wi-Fi trên thiết bị này." else "Wi-Fi not available.")
            return
        }
        localHotspotStarting = true
        showToast(if (isVietnamese()) "Đang bật điểm phát Wi-Fi cục bộ..." else "Starting Local-Only Hotspot...")
        runCatching {
            wifi.startLocalOnlyHotspot(object : android.net.wifi.WifiManager.LocalOnlyHotspotCallback() {
                override fun onStarted(reservation: android.net.wifi.WifiManager.LocalOnlyHotspotReservation?) {
                    localHotspotStarting = false
                    if (reservation == null) return
                    localHotspotReservation = reservation
                    val (ssid, pass) = if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
                        val cfg = reservation.softApConfiguration
                        Pair(cfg.ssid ?: "ICOPY-Direct", cfg.passphrase ?: "")
                    } else {
                        @Suppress("DEPRECATION")
                        val cfg = reservation.wifiConfiguration
                        Pair(cfg?.SSID ?: "ICOPY-Direct", cfg?.preSharedKey ?: "")
                    }
                    localHotspotSsid = ssid
                    localHotspotPass = pass
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) {
                            showDirectHotspotQrModal(ssid, pass)
                        }
                    }
                }
                override fun onStopped() {
                    localHotspotStarting = false
                    localHotspotReservation = null
                    localHotspotSsid = ""
                    localHotspotPass = ""
                }
                override fun onFailed(reason: Int) {
                    localHotspotStarting = false
                    runOnUiThread {
                        showToast(
                            if (isVietnamese()) "Không bật được điểm phát (hãy tắt Hotspot hệ thống nếu đang bật)."
                            else "Could not start hotspot (disable system hotspot if active)."
                        )
                    }
                }
            }, handler)
        }.onFailure {
            localHotspotStarting = false
            showToast(if (isVietnamese()) "Không thể bật điểm phát Wi-Fi cục bộ." else "Failed to start Local-Only Hotspot.")
        }
    }

    private fun showDirectHotspotQrModal(ssid: String, pass: String) {
        val qrPayload = if (pass.isEmpty()) {
            "WIFI:T:nopass;S:${escapeWifiQr(ssid)};;"
        } else {
            "WIFI:T:WPA;S:${escapeWifiQr(ssid)};P:${escapeWifiQr(pass)};;"
        }
        val svg = runCatching {
            Native.request(this, "qr_svg", JSONObject().put("text", qrPayload)).toString()
        }.getOrDefault("")
        val qrBmp = renderQrBitmapFromSvg(svg)

        activeHotspotDialog?.let { runCatching { it.dismiss() } }
        activeHotspotDialog = styledModal(
            if (isVietnamese()) "Phát Wi-Fi Trực tiếp (QR)" else "Direct Wi-Fi Hotspot (QR)",
            onDismiss = { activeHotspotDialog = null }
        ) { body, dialog ->
            body.addView(TextView(this).apply {
                text = if (isVietnamese())
                    "Không tốn 4G · Dùng camera iPhone / Mac / Windows quét mã QR này để nối thẳng tốc độ LAN:"
                else
                    "Zero 4G data · Scan this QR code with iPhone / Mac / Windows for direct LAN speed:"
                textSize = 13f
                setTextColor(Color.parseColor("#64748B"))
                setPadding(0, 0, 0, dp(10))
            })
            if (qrBmp != null) {
                body.addView(ImageView(this).apply {
                    setImageBitmap(qrBmp)
                    scaleType = ImageView.ScaleType.FIT_CENTER
                    background = roundedBg(Color.WHITE, 16, Color.parseColor("#E2E8F0"))
                    setPadding(dp(10), dp(10), dp(10), dp(10))
                    layoutParams = LinearLayout.LayoutParams(dp(220), dp(220)).apply {
                        gravity = Gravity.CENTER_HORIZONTAL
                        bottomMargin = dp(12)
                    }
                })
            }
            body.addView(TextView(this).apply {
                text = "Wi-Fi: $ssid\n${if (isVietnamese()) "Mật khẩu" else "Password"}: $pass"
                textSize = 13.5f
                typeface = Typeface.MONOSPACE
                setTextColor(Color.parseColor("#0F172A"))
                gravity = Gravity.CENTER
                background = roundedBg(Color.parseColor("#F1F5F9"), 12)
                setPadding(dp(12), dp(10), dp(12), dp(10))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { bottomMargin = dp(12) }
            })
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            row.addView(pillButton(
                if (isVietnamese()) "Chép mật khẩu" else "Copy Pass",
                roundedBg(Color.parseColor("#EFF6FF"), 12),
                Color.parseColor("#2563EB"),
                R.drawable.ic_btn_copy
            ) {
                getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("Wi-Fi Password", pass))
                showToast(if (isVietnamese()) "Đã sao chép mật khẩu!" else "Password copied!")
            }.apply {
                setPadding(dp(10), dp(10), dp(10), dp(10))
                layoutParams = LinearLayout.LayoutParams(0, dp(46), 1f).apply { marginEnd = dp(8) }
            })
            row.addView(pillButton(
                if (isVietnamese()) "Tắt điểm phát" else "Stop Hotspot",
                roundedBg(Color.parseColor("#FEF2F2"), 12),
                Color.parseColor("#DC2626"),
                R.drawable.ic_btn_close
            ) {
                runCatching { localHotspotReservation?.close() }
                localHotspotReservation = null
                localHotspotSsid = ""
                localHotspotPass = ""
                dialog.dismiss()
                showToast(if (isVietnamese()) "Đã tắt điểm phát Wi-Fi." else "Hotspot stopped.")
            }.apply {
                setPadding(dp(10), dp(10), dp(10), dp(10))
                layoutParams = LinearLayout.LayoutParams(0, dp(46), 1f)
            })
            body.addView(row)
        }
    }

    override fun onDestroy() {
        runCatching { localHotspotReservation?.close() }
        localHotspotReservation = null
        unregisterAndroidMdns()
        runCatching { autoPinServer?.close() }
        autoPinServer = null
        getSystemService(ClipboardManager::class.java)?.removePrimaryClipChangedListener(clipListener)
        handler.removeCallbacks(resetStatusRunnable)
        handler.removeCallbacks(refresh)
        worker.shutdown()
        super.onDestroy()
    }

    private fun chooseLanguage() {
        val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val currentCode = prefs.getString(KEY_LANG, "") ?: ""
        data class LangOption(val code: String, val badge: String, val title: String, val sub: String)
        val options = listOf(
            LangOption(
                "",
                "AUTO",
                getString(R.string.android_lang_system),
                if (isVietnamese()) "Tự động theo ngôn ngữ máy" else "Follow device language"
            ),
            LangOption("en", "EN", "English", "Canonical English"),
            LangOption("vi", "VI", "Tiếng Việt", "Vietnamese"),
        )
        styledModal(getString(R.string.android_language)) { body, dlg ->
            options.forEachIndexed { idx, opt ->
                val selected = currentCode == opt.code
                val row = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = roundedBg(
                        if (selected) Color.parseColor("#EFF6FF") else Color.parseColor("#F8FAFC"),
                        16,
                        if (selected) Color.parseColor("#2563EB") else Color.parseColor("#E2E8F0")
                    )
                    setPadding(dp(14), dp(12), dp(14), dp(12))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { if (idx > 0) topMargin = dp(10) }
                    setOnClickListener {
                        prefs.edit().putString(KEY_LANG, opt.code).apply()
                        dlg.dismiss()
                        recreate()
                    }
                }
                row.addView(TextView(this).apply {
                    text = opt.badge
                    textSize = 11f
                    typeface = Typeface.DEFAULT_BOLD
                    gravity = Gravity.CENTER
                    setTextColor(if (selected) Color.WHITE else Color.parseColor("#334155"))
                    background = roundedBg(
                        if (selected) Color.parseColor("#2563EB") else Color.parseColor("#E2E8F0"),
                        10
                    )
                    layoutParams = LinearLayout.LayoutParams(dp(44), dp(32)).apply {
                        marginEnd = dp(12)
                    }
                })
                row.addView(LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    addView(TextView(this@PhoneActivity).apply {
                        text = opt.title
                        textSize = 15f
                        typeface = Typeface.DEFAULT_BOLD
                        setTextColor(if (selected) Color.parseColor("#1D4ED8") else Color.parseColor("#0F172A"))
                    })
                    addView(TextView(this@PhoneActivity).apply {
                        text = opt.sub
                        textSize = 12f
                        setTextColor(Color.parseColor("#64748B"))
                    })
                })
                if (selected) {
                    row.addView(TextView(this).apply {
                        text = "✓"
                        textSize = 16f
                        typeface = Typeface.DEFAULT_BOLD
                        setTextColor(Color.parseColor("#2563EB"))
                        setPadding(dp(8), 0, dp(2), 0)
                    })
                }
                body.addView(row)
            }
        }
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

    @Volatile private var autoPinServer: ServerSocket? = null
    @Volatile private var mdnsRegListener: NsdManager.RegistrationListener? = null
    @Volatile private var activePinCode: String? = null

    private fun registerAndroidMdns() {
        if (mdnsRegListener != null) return
        val nsd = getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
        worker.execute {
            runCatching {
                val ident = Native.request(this, "identity") as JSONObject
                val myFp = ident.getString("fingerprint")
                val devName = localDeviceName()
                val info = NsdServiceInfo().apply {
                    serviceName = devName
                    serviceType = "_icopy._tcp."
                    port = 43727
                    setAttribute("id", myFp)
                    setAttribute("name", devName)
                }
                val listener = object : NsdManager.RegistrationListener {
                    override fun onServiceRegistered(serviceInfo: NsdServiceInfo) {}
                    override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {}
                    override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {}
                    override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {}
                }
                mdnsRegListener = listener
                nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
            }
        }
    }

    private fun unregisterAndroidMdns() {
        val listener = mdnsRegListener ?: return
        mdnsRegListener = null
        val nsd = getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
        runCatching { nsd.unregisterService(listener) }
    }
    @Volatile private var activePinExpiresAt: Long = 0L
    @Volatile private var activePinAttempts: Int = 0
    private var activePinDialog: android.app.Dialog? = null

    private fun startAutoPinService() {
        if (autoPinServer != null) return
        Thread {
            runCatching {
                val ss = ServerSocket(43729)
                autoPinServer = ss
                while (!ss.isClosed && !isDestroyed) {
                    val sock = try { ss.accept() } catch (_: Exception) { break }
                    Thread {
                        runCatching {
                            sock.use { s ->
                                s.soTimeout = 8000
                                val req = readFramedJson(s)
                                if (req.optString("action") == "cancel_pin") {
                                    activePinCode = null
                                    runOnUiThread {
                                        if (!isFinishing && !isDestroyed) {
                                            activePinDialog?.dismiss()
                                            activePinDialog = null
                                        }
                                    }
                                    writeFramedJson(s, JSONObject().put("ok", true))
                                    return@use
                                }
                                if (req.optString("action") == "check_trust") {
                                    val peerCode = req.optString("cert_b64").trim()
                                    val resp = if (peerCode.isNotEmpty()) {
                                        runCatching {
                                            val callerFp = certSha256(peerCode)
                                            val arr = Native.request(this, "peers") as JSONArray
                                            val found = (0 until arr.length()).any { arr.getString(it) == callerFp }
                                            if (found) {
                                                JSONObject().put("ok", true).put("device_name", localDeviceName())
                                            } else {
                                                JSONObject().put("ok", false).put("error", "not_trusted")
                                            }
                                        }.getOrElse {
                                            JSONObject().put("ok", false).put("error", "busy")
                                        }
                                    } else {
                                        JSONObject().put("ok", false).put("error", "invalid_request")
                                    }
                                    writeFramedJson(s, resp)
                                    return@use
                                }
                                if (req.optString("action") == "revoke") {
                                    val peerCode = req.optString("cert_b64").trim()
                                    if (peerCode.isNotEmpty()) {
                                        val callerFp = certSha256(peerCode)
                                        runCatching {
                                            Native.request(this, "revoke", JSONObject().put("peer", callerFp))
                                        }
                                        runOnUiThread {
                                            if (!isFinishing && !isDestroyed) {
                                                refreshPeerCount()
                                            }
                                        }
                                    }
                                    writeFramedJson(s, JSONObject().put("ok", true))
                                    return@use
                                }
                                if (req.optString("action") == "pair_request") {
                                    val requester = req.optString("device_name").ifBlank {
                                        s.inetAddress?.hostAddress ?: "ICOPY"
                                    }
                                    val peerCode = req.optString("cert_b64").trim()
                                    if (peerCode.isEmpty()) {
                                        writeFramedJson(s, JSONObject().put("ok", false).put("error", "invalid peer certificate"))
                                        return@use
                                    }
                                    val latch = java.util.concurrent.CountDownLatch(1)
                                    val acceptedRef = java.util.concurrent.atomic.AtomicReference<Boolean?>(null)
                                    runOnUiThread {
                                        if (isFinishing || isDestroyed) {
                                            acceptedRef.compareAndSet(null, false)
                                            latch.countDown()
                                            return@runOnUiThread
                                        }
                                        activePinDialog?.dismiss()
                                        activePinDialog = styledModal(
                                            if (isVietnamese()) "Yêu cầu kết nối" else "Connection Request",
                                            onDismiss = {
                                                if (acceptedRef.compareAndSet(null, false)) latch.countDown()
                                            }
                                        ) { body, dlg ->
                                            body.addView(TextView(this).apply {
                                                text = if (isVietnamese())
                                                    "$requester đang muốn ghép nối với máy này. Đồng ý kết nối không?"
                                                else
                                                    "$requester wants to pair with this device. Allow connection?"
                                                textSize = 14f
                                                setTextColor(Color.parseColor("#334155"))
                                                setPadding(0, dp(4), 0, dp(14))
                                            })
                                            val row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
                                            row.addView(pillButton(
                                                if (isVietnamese()) "Từ chối" else "Decline",
                                                roundedBg(Color.parseColor("#F1F5F9"), 13),
                                                Color.parseColor("#0F172A"),
                                                R.drawable.ic_btn_close
                                            ) {
                                                acceptedRef.compareAndSet(null, false)
                                                latch.countDown()
                                                dlg.dismiss()
                                            }.apply {
                                                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) }
                                            })
                                            row.addView(pillButton(
                                                if (isVietnamese()) "Đồng ý" else "Accept",
                                                gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 13),
                                                Color.WHITE,
                                                R.drawable.ic_chip_link
                                            ) {
                                                acceptedRef.compareAndSet(null, true)
                                                latch.countDown()
                                                dlg.dismiss()
                                            }.apply {
                                                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                                            })
                                            body.addView(row)
                                        }
                                    }
                                    val decided = latch.await(60, java.util.concurrent.TimeUnit.SECONDS)
                                    val approved = decided && acceptedRef.get() == true
                                    if (!decided) {
                                        runOnUiThread { activePinDialog?.dismiss() }
                                    }
                                    if (approved) {
                                        val peerFp = certSha256(peerCode)
                                        val pairRes = runCatching {
                                            Native.request(this, "pair", JSONObject().put("code", peerCode).put("fingerprint", peerFp))
                                            val ip = s.inetAddress?.hostAddress
                                            if (!ip.isNullOrBlank()) {
                                                Native.request(this, "set_addr", JSONObject().put("peer", peerFp).put("addr", "$ip:43727"))
                                                getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).edit()
                                                    .putString("peer_ip_$peerFp", ip)
                                                    .putString("peer_name_$peerFp", requester)
                                                    .apply()
                                            }
                                            val myId = Native.request(this, "identity") as JSONObject
                                            myId.getString("code")
                                        }
                                        val myCode = pairRes.getOrNull()
                                        if (myCode != null) {
                                            writeFramedJson(
                                                s,
                                                JSONObject()
                                                    .put("ok", true)
                                                    .put("cert_b64", myCode)
                                                    .put("device_name", localDeviceName())
                                            )
                                            runOnUiThread {
                                                if (!isFinishing && !isDestroyed) {
                                                    refreshPeerCount()
                                                    showToast(if (isVietnamese()) "Đã ghép nối với $requester!" else "Paired with $requester!")
                                                }
                                            }
                                        } else {
                                            writeFramedJson(s, JSONObject().put("ok", false).put("error", pairRes.exceptionOrNull()?.message ?: "pair failed"))
                                        }
                                    } else {
                                        writeFramedJson(s, JSONObject().put("ok", false).put("error", if (decided) "declined" else "timed out"))
                                    }
                                    return@use
                                }
                                if (req.optString("action") == "request") {
                                    val requester = req.optString("device_name").ifBlank {
                                        s.inetAddress?.hostAddress ?: "ICOPY"
                                    }
                                    val pin = "%06d".format(SecureRandom().nextInt(1_000_000))
                                    activePinCode = pin
                                    activePinExpiresAt = System.currentTimeMillis() + 120_000L
                                    activePinAttempts = 0
                                    writeFramedJson(
                                        s,
                                        JSONObject()
                                            .put("ok", true)
                                            .put("device_name", localDeviceName())
                                    )
                                    runOnUiThread {
                                        if (!isFinishing && !isDestroyed) {
                                            showPinModal(pin, requester)
                                        }
                                    }
                                    return@use
                                }
                                val expected = activePinCode
                                val now = System.currentTimeMillis()
                                if (expected == null || now > activePinExpiresAt) {
                                    activePinCode = null
                                    writeFramedJson(s, JSONObject().put("ok", false).put("error", "PIN expired"))
                                    return@use
                                }
                                activePinAttempts++
                                val gotPin = req.optString("pin").filter { it.isDigit() }
                                if (gotPin != expected) {
                                    if (activePinAttempts >= 3) activePinCode = null
                                    writeFramedJson(s, JSONObject().put("ok", false).put("error", "invalid PIN"))
                                    return@use
                                }
                                activePinCode = null
                                val myIdent = Native.request(this, "identity") as JSONObject
                                val myCode = myIdent.getString("code")
                                val peerCode = req.getString("cert_b64")
                                val peerFp = certSha256(peerCode)
                                Native.request(this, "pair", JSONObject().put("code", peerCode).put("fingerprint", peerFp))
                                val remoteName = req.optString("device_name").ifBlank { "ICOPY" }
                                savePeerName(peerFp, remoteName)
                                s.inetAddress?.hostAddress?.let { savePeerIp(peerFp, it) }
                                writeFramedJson(
                                    s,
                                    JSONObject()
                                        .put("ok", true)
                                        .put("cert_b64", myCode)
                                        .put("device_name", localDeviceName())
                                )
                                runOnUiThread {
                                    if (!isFinishing && !isDestroyed) {
                                        activePinDialog?.dismiss()
                                        activePinDialog = null
                                        refreshPeerCount()
                                        setTransientStatus(
                                            if (isVietnamese()) "● Đã ghép nối với $remoteName!" else "● Paired with $remoteName!"
                                        )
                                        showToast(
                                            if (isVietnamese()) "Đã ghép nối thành công với $remoteName!" else "Paired with $remoteName!"
                                        )
                                    }
                                }
                            }
                        }
                    }.start()
                }
            }
        }.start()
    }

    private fun showPinModal(pin: String, requesterName: String?) {
        activePinDialog?.dismiss()
        val formatted = "${pin.substring(0, 3)} ${pin.substring(3)}"
        val ip = localIpv4()
        val title = if (requesterName != null) {
            if (isVietnamese()) "Yêu cầu kết nối" else "Pairing Request"
        } else {
            if (isVietnamese()) "Mã QR & PIN 6 số" else "QR Code & 6-Digit PIN"
        }
        val subtitle = if (requesterName != null) {
            if (isVietnamese()) "$requesterName đang muốn ghép nối. Nhập 6 số này trên máy kia:"
            else "$requesterName wants to pair. Enter this 6-digit PIN on that device:"
        } else {
            if (isVietnamese()) "Quét QR bằng camera máy kia · IP: $ip · 2 phút"
            else "Scan QR with another device · IP: $ip · 2 min"
        }
        val qrBmp = if (requesterName == null && ip.contains(".")) {
            val encName = java.net.URLEncoder.encode(localDeviceName(), "UTF-8")
            val qrUri = "icopy://pair?ip=$ip&pin=$pin&name=$encName"
            val svg = runCatching {
                Native.request(this, "qr_svg", JSONObject().put("text", qrUri)).toString()
            }.getOrDefault("")
            renderQrBitmapFromSvg(svg)
        } else null
        activePinDialog = styledModal(
            title,
            onDismiss = {
                if (activePinCode == pin) activePinCode = null
            }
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
            if (qrBmp != null) {
                pinCard.addView(ImageView(this).apply {
                    setImageBitmap(qrBmp)
                    scaleType = ImageView.ScaleType.FIT_CENTER
                    background = roundedBg(Color.WHITE, 14, Color.parseColor("#E2E8F0"))
                    setPadding(dp(8), dp(8), dp(8), dp(8))
                    layoutParams = LinearLayout.LayoutParams(dp(196), dp(196)).apply {
                        gravity = Gravity.CENTER_HORIZONTAL
                        bottomMargin = dp(12)
                    }
                })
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
                text = subtitle
                textSize = 12.5f
                setTextColor(Color.parseColor("#475569"))
                gravity = Gravity.CENTER
                setPadding(0, dp(6), 0, 0)
            })
            body.addView(pinCard)
            body.addView(pillButton(
                getString(R.string.android_close),
                roundedBg(Color.parseColor("#F1F5F9"), 13),
                Color.parseColor("#0F172A"),
                R.drawable.ic_btn_close
            ) { dlg.dismiss() })
        }
    }

    private fun openWebShareModal() {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        val clipText = cm?.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)?.toString()?.trim().orEmpty()
        worker.execute {
            val res = runCatching {
                val args = JSONObject()
                if (clipText.isNotEmpty()) args.put("text", clipText)
                Native.request(this, "web_share_start", args) as JSONObject
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                res.onSuccess { info ->
                    val url = info.optString("url", "")
                    val svg = info.optString("qr_svg", "")
                    val qrBmp = renderQrBitmapFromSvg(svg)
                    styledModal(if (isVietnamese()) "Chia sẻ Web (QR)" else "Web Share (QR)") { body, dlg ->
                        body.addView(TextView(this).apply {
                            text = if (isVietnamese())
                                "Máy khác (không cần cài ICOPY) chỉ cần cùng Wi-Fi và quét mã QR này để tải hoặc gửi tệp qua trình duyệt:"
                            else
                                "Any device on the same Wi-Fi can scan this QR code to download or upload via browser without installing ICOPY:"
                            textSize = 13f
                            setTextColor(Color.parseColor("#64748B"))
                            setPadding(0, 0, 0, dp(10))
                        })
                        if (qrBmp != null) {
                            body.addView(ImageView(this).apply {
                                setImageBitmap(qrBmp)
                                scaleType = ImageView.ScaleType.FIT_CENTER
                                background = roundedBg(Color.WHITE, 16, Color.parseColor("#E2E8F0"))
                                setPadding(dp(10), dp(10), dp(10), dp(10))
                                layoutParams = LinearLayout.LayoutParams(dp(210), dp(210)).apply {
                                    gravity = Gravity.CENTER_HORIZONTAL
                                    bottomMargin = dp(10)
                                }
                            })
                        }
                        body.addView(TextView(this).apply {
                            text = url
                            textSize = 12.5f
                            typeface = Typeface.MONOSPACE
                            setTextColor(Color.parseColor("#2563EB"))
                            gravity = Gravity.CENTER
                            background = roundedBg(Color.parseColor("#EFF6FF"), 12)
                            setPadding(dp(10), dp(9), dp(10), dp(9))
                            layoutParams = LinearLayout.LayoutParams(
                                LinearLayout.LayoutParams.MATCH_PARENT,
                                LinearLayout.LayoutParams.WRAP_CONTENT
                            ).apply { bottomMargin = dp(12) }
                        })
                        val row = LinearLayout(this).apply {
                            orientation = LinearLayout.HORIZONTAL
                            gravity = Gravity.CENTER_VERTICAL
                        }
                        row.addView(pillButton(
                            if (isVietnamese()) "Chép link" else "Copy link",
                            roundedBg(Color.parseColor("#EFF6FF"), 12),
                            Color.parseColor("#2563EB"),
                            R.drawable.ic_btn_open
                        ) {
                            val c = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            c?.setPrimaryClip(ClipData.newPlainText("ICOPY Web Share", url))
                            showToast(if (isVietnamese()) "Đã sao chép đường dẫn Web QR!" else "Web Share link copied!")
                        }.apply {
                            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) }
                        })
                        row.addView(pillButton(
                            if (isVietnamese()) "Tắt Web QR" else "Stop",
                            roundedBg(Color.parseColor("#FEF2F2"), 12),
                            Color.parseColor("#DC2626"),
                            R.drawable.ic_btn_close
                        ) {
                            worker.execute { runCatching { Native.request(this, "web_share_stop", JSONObject()) } }
                            dlg.dismiss()
                            showToast(if (isVietnamese()) "Đã tắt Chia sẻ Web (QR)" else "Web Share stopped")
                        }.apply {
                            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                        })
                        body.addView(row)
                    }
                }.onFailure { err ->
                    showToast(err.message ?: if (isVietnamese()) "Không bật được Web Share" else "Could not start Web Share")
                }
            }
        }
    }

    private fun launchPairingQrScanner() {
        val options = com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions.Builder()
            .setBarcodeFormats(com.google.mlkit.vision.barcode.common.Barcode.FORMAT_QR_CODE)
            .enableAutoZoom()
            .build()
        val scanner = com.google.mlkit.vision.codescanner.GmsBarcodeScanning.getClient(this, options)
        scanner.startScan()
            .addOnSuccessListener { barcode ->
                val raw = barcode.rawValue?.trim().orEmpty()
                handleScannedPairingQr(raw)
            }
            .addOnFailureListener {
                showToast(
                    if (isVietnamese()) "Không mở được camera quét QR — bạn có thể dùng Camera máy quét trực tiếp mã QR"
                    else "Could not open QR scanner — you can also scan with the system Camera app"
                )
            }
    }

    private fun handleScannedPairingQr(raw: String) {
        val uri = runCatching { Uri.parse(raw) }.getOrNull()
        if (uri != null && uri.scheme.equals("icopy", ignoreCase = true) && uri.host.equals("pair", ignoreCase = true)) {
            val ip = uri.getQueryParameter("ip")?.trim().orEmpty()
            val pin = uri.getQueryParameter("pin")?.filter { it.isDigit() }.orEmpty()
            val name = uri.getQueryParameter("name")?.trim().orEmpty().ifBlank { ip }
            if (ip.isNotEmpty() && pin.length == 6) {
                showToast(if (isVietnamese()) "Đang ghép qua mã QR với $name…" else "Pairing via QR with $name…")
                connectPinToHost(ip, name, pin)
                return
            }
        }
        showToast(if (isVietnamese()) "Mã QR ghép nối ICOPY không hợp lệ" else "Invalid ICOPY pairing QR code")
    }

    private fun showSixDigitPin() {
        worker.execute {
            runCatching {
                Native.request(
                    this,
                    "set_device_name",
                    JSONObject().put("name", localAndroidDeviceName())
                )
            }
        }
        startAutoPinService()
        val pin = "%06d".format(SecureRandom().nextInt(1_000_000))
        activePinCode = pin
        activePinExpiresAt = System.currentTimeMillis() + 120_000L
        activePinAttempts = 0
        showPinModal(pin, null)
    }

    private fun startTrustSyncLoop() {
        Thread {
            while (!isDestroyed && !isFinishing) {
                try {
                    Thread.sleep(5000)
                } catch (_: InterruptedException) {
                    break
                }
                if (isDestroyed || isFinishing) break
                runCatching {
                    val myIdent = Native.request(this, "identity") as JSONObject
                    val myCode = myIdent.getString("code")
                    val peers = Native.request(this, "peers") as JSONArray
                    val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    var anyRemoved = false
                    for (i in 0 until peers.length()) {
                        val peerId = peers.getString(i)
                        val ip = prefs.getString("peer_ip_$peerId", null)?.trim().orEmpty()
                        if (ip.isEmpty()) continue
                        runCatching {
                            Socket().use { sock ->
                                sock.connect(InetSocketAddress(ip, 43729), 900)
                                sock.soTimeout = 900
                                writeFramedJson(
                                    sock,
                                    JSONObject()
                                        .put("action", "check_trust")
                                        .put("pin", "")
                                        .put("cert_b64", myCode)
                                        .put("device_name", localDeviceName())
                                )
                                val resp = readFramedJson(sock)
                                if (!resp.optBoolean("ok", true) && resp.optString("error") == "not_trusted") {
                                    Native.request(this, "revoke", JSONObject().put("peer", peerId))
                                    anyRemoved = true
                                }
                            }
                        }
                    }
                    if (anyRemoved) {
                        runOnUiThread {
                            if (!isFinishing && !isDestroyed) refreshPeerCount()
                        }
                    }
                }
            }
        }.start()
    }

    private fun savePeerIp(peerId: String, ip: String) {
        if (ip.isBlank()) return
        getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit().putString("peer_ip_$peerId", ip.trim()).apply()
        // Also hand the LAN address to the native core so sends never depend on mDNS discovery.
        runCatching {
            Native.request(
                this,
                "set_addr",
                JSONObject().put("peer", peerId).put("addr", "${ip.trim()}:43727")
            )
        }
    }

    private fun notifyPeerRevoke(peerId: String) {
        val ip = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getString("peer_ip_$peerId", null)?.trim().orEmpty()
        if (ip.isEmpty()) return
        worker.execute {
            runCatching {
                val myIdent = Native.request(this, "identity") as JSONObject
                val myCode = myIdent.getString("code")
                Socket().use { sock ->
                    sock.connect(InetSocketAddress(ip, 43729), 1500)
                    sock.soTimeout = 1500
                    writeFramedJson(
                        sock,
                        JSONObject()
                            .put("action", "revoke")
                            .put("pin", "")
                            .put("cert_b64", myCode)
                            .put("device_name", localDeviceName())
                    )
                    readFramedJson(sock)
                }
            }
        }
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
                    savePeerIp(peerFp, targetIp)
                    remoteName
                }
            }
            runOnUiThread {
                if (!isFinishing && !isDestroyed) {
                    res.onSuccess { name ->
                        refreshPeerCount()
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
        // 1-Tap Pairing: send direct approval request to the remote device (Accept / Decline).
        showToast(
            if (isVietnamese()) "Đang chờ $displayName bấm Đồng ý…"
            else "Waiting for $displayName to accept…"
        )
        worker.execute {
            val res = runCatching {
                val myId = Native.request(this, "identity") as JSONObject
                val myCode = myId.getString("code")
                Socket().use { sock ->
                    sock.connect(InetSocketAddress(targetIp, 43729), 3000)
                    sock.soTimeout = 65_000
                    writeFramedJson(
                        sock,
                        JSONObject()
                            .put("action", "pair_request")
                            .put("pin", "")
                            .put("cert_b64", myCode)
                            .put("device_name", localDeviceName())
                    )
                    val resp = readFramedJson(sock)
                    if (!resp.optBoolean("ok", false)) {
                        val err = resp.optString("error", "declined")
                        error(err)
                    }
                    val peerCode = resp.getString("cert_b64").trim()
                    val peerFp = certSha256(peerCode)
                    val peerName = resp.optString("device_name").ifBlank { displayName }
                    Native.request(this, "pair", JSONObject().put("code", peerCode).put("fingerprint", peerFp))
                    Native.request(this, "set_addr", JSONObject().put("peer", peerFp).put("addr", "$targetIp:43727"))
                    getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).edit()
                        .putString("peer_ip_$peerFp", targetIp)
                        .putString("peer_name_$peerFp", peerName)
                        .apply()
                    peerName
                }
            }
            runOnUiThread {
                if (!isFinishing && !isDestroyed) {
                    res.onSuccess { pairedName ->
                        refreshPeerCount()
                        showToast(if (isVietnamese()) "Đã ghép nối với $pairedName!" else "Paired with $pairedName!")
                    }.onFailure { err ->
                        val msg = err.message.orEmpty()
                        showToast(
                            when {
                                msg.contains("declined", ignoreCase = true) ->
                                    if (isVietnamese()) "Thiết bị bên kia đã từ chối kết nối" else "Connection declined"
                                msg.contains("timed out", ignoreCase = true) ->
                                    if (isVietnamese()) "Yêu cầu kết nối đã hết thời gian" else "Connection request timed out"
                                else -> msg.ifBlank { if (isVietnamese()) "Không kết nối được" else "Connection failed" }
                            }
                        )
                    }
                }
            }
        }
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
        val discovered = LinkedHashMap<String, Triple<String, String, String>>() // ip -> (name, id, kind)
        val pairedIds = HashSet<String>()
        val discoveryListeners = ArrayList<NsdManager.DiscoveryListener>()
        var scanDialog: android.app.Dialog? = null

        fun renderNearby() {
            nearbyList.removeAllViews()
            if (discovered.isEmpty()) {
                nearbyHeader.text = if (isVietnamese()) "Đang quét thiết bị gần đây trên Wi-Fi..." else "Scanning nearby Wi-Fi devices..."
                return
            }
            nearbyHeader.text = if (isVietnamese()) "Thiết bị tìm thấy trên Wi-Fi:" else "Nearby Wi-Fi devices:"
            discovered.forEach { (ip, item) ->
                val (label, peerId, kind) = item
                val isApple = kind == "Apple"
                val alreadyPaired = !isApple && peerId.isNotEmpty() && pairedIds.contains(peerId)
                val row = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = roundedBg(
                        when {
                            alreadyPaired -> Color.parseColor("#ECFDF5")
                            isApple -> Color.parseColor("#F8FAFC")
                            else -> Color.parseColor("#EFF6FF")
                        },
                        14
                    )
                    setPadding(dp(14), dp(12), dp(14), dp(12))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(8) }
                    setOnClickListener {
                        if (isApple) {
                            showToast(
                                if (isVietnamese()) "$label đồng bộ tự động qua cầu nối Mac Continuity (không cần cài app)"
                                else "$label syncs via Mac Continuity Bridge (no iOS app needed)"
                            )
                        } else if (alreadyPaired) {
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
                    text = if (isApple) "$label (Apple)" else label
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
                    text = when {
                        isApple -> "Apple"
                        alreadyPaired -> if (isVietnamese()) "✓ Đã ghép" else "✓ Paired"
                        else -> if (isVietnamese()) "Kết nối" else "Connect"
                    }
                    textSize = 12.5f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(
                        when {
                            isApple -> Color.parseColor("#64748B")
                            alreadyPaired -> Color.parseColor("#059669")
                            else -> Color.parseColor("#2563EB")
                        }
                    )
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
            val serviceTypes = listOf(
                "_icopy._tcp." to "ICOPY",
                "_apple-mobdev2._tcp." to "Apple",
                "_remotepairing._tcp." to "Apple",
                "_companion-link._tcp." to "Apple",
                "_airplay._tcp." to "Apple"
            )
            // Android NsdManager only permits one active resolveService() at a time;
            // queue all discovered services sequentially to avoid FAILURE_ALREADY_ACTIVE (code 3).
            val resolveQueue = java.util.concurrent.ConcurrentLinkedQueue<Triple<NsdServiceInfo, String, Boolean>>()
            val isResolving = java.util.concurrent.atomic.AtomicBoolean(false)
            val scanClosed = java.util.concurrent.atomic.AtomicBoolean(false)

            fun drainResolveQueue() {
                if (scanClosed.get() || !isResolving.compareAndSet(false, true)) return
                val next = resolveQueue.poll()
                if (next == null) {
                    isResolving.set(false)
                    return
                }
                val (svcInfo, kind, isIosSvc) = next
                @Suppress("DEPRECATION")
                nsd.resolveService(svcInfo, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(info: NsdServiceInfo, errorCode: Int) {
                        isResolving.set(false)
                        drainResolveQueue()
                    }
                    override fun onServiceResolved(info: NsdServiceInfo) {
                        try {
                            val v4Addr = if (android.os.Build.VERSION.SDK_INT >= 34) {
                                info.hostAddresses.firstOrNull { it is java.net.Inet4Address }
                                    ?: info.hostAddresses.firstOrNull()
                            } else {
                                @Suppress("DEPRECATION")
                                info.host
                            }
                            val host = v4Addr?.hostAddress?.substringBefore('%') ?: return
                            if (host == myIp || host == "127.0.0.1" || host == "::1") return
                            val label: String
                            val txtId: String
                            if (kind == "ICOPY") {
                                val txtName = info.attributes["name"]?.toString(Charsets.UTF_8)?.trim().orEmpty()
                                txtId = info.attributes["id"]?.toString(Charsets.UTF_8)?.trim().orEmpty()
                                label = if (txtName.isNotEmpty()) txtName else {
                                    if (isVietnamese()) "Máy ICOPY" else "ICOPY Device"
                                }
                                if (txtId.isNotEmpty()) {
                                    if (txtName.isNotEmpty()) savePeerName(txtId, txtName)
                                    savePeerIp(txtId, host)
                                }
                            } else {
                                txtId = ""
                                val hostClean = v4Addr.hostName
                                    ?.removeSuffix(".")
                                    ?.removeSuffix(".local")
                                    ?.trim()
                                    .orEmpty()
                                val svcName = info.serviceName?.trim().orEmpty()
                                label = when {
                                    isIosSvc && hostClean.isNotEmpty() && hostClean != host -> hostClean
                                    isIosSvc -> "iPhone / iPad"
                                    svcName.isNotEmpty() -> svcName
                                    else -> "Apple"
                                }
                            }
                            runOnUiThread {
                                if (!isFinishing && !isDestroyed) {
                                    val existing = discovered[host]
                                    if (existing == null || existing.third != "ICOPY" || kind == "ICOPY") {
                                        discovered[host] = Triple(label, txtId, kind)
                                        renderNearby()
                                    }
                                }
                            }
                        } finally {
                            isResolving.set(false)
                            drainResolveQueue()
                        }
                    }
                })
            }

            for ((svcType, kind) in serviceTypes) {
                val isIosSvc = svcType.contains("mobdev") || svcType.contains("remotepairing")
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
                        resolveQueue.add(Triple(serviceInfo, kind, isIosSvc))
                        drainResolveQueue()
                    }
                }
                discoveryListeners.add(listener)
                runCatching { nsd.discoverServices(svcType, NsdManager.PROTOCOL_DNS_SD, listener) }
            }

            scanDialog = styledModal(
                if (isVietnamese()) "Tìm máy gần đây" else "Nearby Devices",
                onDismiss = {
                    scanClosed.set(true)
                    resolveQueue.clear()
                    discoveryListeners.forEach { l -> runCatching { nsd.stopServiceDiscovery(l) } }
                }
            ) { modalBody, dlg ->
                body.setPadding(0, 0, 0, dp(8))
                modalBody.addView(body)
                val actions = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { topMargin = dp(6) }
                }
                actions.addView(pillButton(
                    if (isVietnamese()) "Nhập IP thủ công" else "Manual IP",
                    roundedBg(Color.parseColor("#EFF6FF"), 13),
                    Color.parseColor("#2563EB"),
                    R.drawable.ic_btn_wifi
                ) {
                    dlg.dismiss()
                    pairWithManualIp()
                }.apply {
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) }
                })
                actions.addView(pillButton(
                    getString(R.string.android_close),
                    roundedBg(Color.parseColor("#F1F5F9"), 13),
                    Color.parseColor("#0F172A"),
                    R.drawable.ic_btn_close
                ) { dlg.dismiss() }.apply {
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                })
                modalBody.addView(actions)
            }
            return
        }

        scanDialog = styledModal(
            if (isVietnamese()) "Tìm máy gần đây" else "Nearby Devices",
            onDismiss = {
                discoveryListeners.forEach { l -> runCatching { nsd?.stopServiceDiscovery(l) } }
            }
        ) { modalBody, dlg ->
            body.setPadding(0, 0, 0, dp(8))
            modalBody.addView(body)
            val actions = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(6) }
            }
            actions.addView(pillButton(
                if (isVietnamese()) "Nhập IP thủ công" else "Manual IP",
                roundedBg(Color.parseColor("#EFF6FF"), 13),
                Color.parseColor("#2563EB"),
                R.drawable.ic_btn_wifi
            ) {
                dlg.dismiss()
                pairWithManualIp()
            }.apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) }
            })
            actions.addView(pillButton(
                getString(R.string.android_close),
                roundedBg(Color.parseColor("#F1F5F9"), 13),
                Color.parseColor("#0F172A"),
                R.drawable.ic_btn_close
            ) { dlg.dismiss() }.apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            })
            modalBody.addView(actions)
        }
    }

    private fun pairWithManualIp() {
        val ipInput = EditText(this).apply {
            hint = if (isVietnamese()) "IP máy bên kia (vd: 192.168.1.151)" else "Other device IP (e.g. 192.168.1.151)"
            textSize = 14f
            setTextColor(Color.parseColor("#0F172A"))
            setHintTextColor(Color.parseColor("#94A3B8"))
            background = roundedBg(Color.parseColor("#F1F5F9"), 13)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            setSingleLine(true)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(10) }
        }
        val pinInput = EditText(this).apply {
            hint = if (isVietnamese()) "Mã PIN 6 số (để trống để tự bật mã)" else "6-digit PIN (leave blank to auto-request)"
            inputType = android.text.InputType.TYPE_CLASS_NUMBER
            textSize = 14f
            setTextColor(Color.parseColor("#0F172A"))
            setHintTextColor(Color.parseColor("#94A3B8"))
            background = roundedBg(Color.parseColor("#F1F5F9"), 13)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            setSingleLine(true)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(12) }
        }
        styledModal(if (isVietnamese()) "Nhập IP & Mã 6 số" else "Manual IP & 6-Digit PIN") { modalBody, dlg ->
            modalBody.addView(ipInput)
            modalBody.addView(pinInput)
            val actions = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
            actions.addView(pillButton(
                getString(R.string.android_cancel),
                roundedBg(Color.parseColor("#F1F5F9"), 13),
                Color.parseColor("#0F172A"),
                R.drawable.ic_btn_close
            ) { dlg.dismiss() }.apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) }
            })
            actions.addView(pillButton(
                if (isVietnamese()) "Kết nối" else "Connect",
                gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 13),
                Color.WHITE,
                R.drawable.ic_chip_link
            ) {
                val ip = ipInput.text.toString().trim()
                val pin = pinInput.text.toString().filter { it.isDigit() }
                if (ip.isEmpty()) {
                    showToast(if (isVietnamese()) "Nhập địa chỉ IP" else "Enter IP address")
                    return@pillButton
                }
                dlg.dismiss()
                if (pin.isEmpty()) {
                    promptPinForDevice(ip, ip)
                } else {
                    connectPinToHost(ip, ip, pin)
                }
            }.apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            })
            modalBody.addView(actions)
        }
    }

    private fun showDevicePickerModal(ids: Array<String>, allowAll: Boolean = false, onSelect: (String) -> Unit, onSelectAll: (() -> Unit)? = null) {
        styledModal(getString(R.string.android_choose_device)) { modalBody, dlg ->
            if (allowAll && ids.size > 1 && onSelectAll != null) {
                modalBody.addView(pillButton(
                    if (isVietnamese()) "Gửi tất cả thiết bị (${ids.size})" else "Send to all devices (${ids.size})",
                    gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#10B981"), 14),
                    Color.WHITE,
                    R.drawable.ic_btn_send
                ) {
                    dlg.dismiss()
                    onSelectAll()
                }.apply {
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(10) }
                })
            }
            ids.forEach { id ->
                val row = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    background = roundedBg(Color.parseColor("#F8FAFC"), 14)
                    setPadding(dp(14), dp(13), dp(14), dp(13))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(8) }
                    setOnClickListener {
                        dlg.dismiss()
                        onSelect(id)
                    }
                }
                row.addView(TextView(this).apply {
                    text = peerDisplayName(id)
                    textSize = 15f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#0F172A"))
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                })
                row.addView(TextView(this).apply {
                    text = "›"
                    textSize = 20f
                    setTextColor(Color.parseColor("#94A3B8"))
                })
                modalBody.addView(row)
            }
            modalBody.addView(pillButton(
                getString(R.string.android_cancel),
                roundedBg(Color.parseColor("#F1F5F9"), 13),
                Color.parseColor("#0F172A"),
                R.drawable.ic_btn_close
            ) { dlg.dismiss() }.apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(4) }
            })
        }
    }

    private fun choosePeer(action: (String) -> Unit) = task("peers") { value ->
        val peers = value as JSONArray
        val ids = Array(peers.length()) { peers.getString(it) }
        if (ids.isEmpty()) {
            status.text = getString(R.string.android_no_paired_devices)
        } else {
            showDevicePickerModal(ids, allowAll = false, onSelect = action)
        }
    }

    private fun localAndroidDeviceName(): String {
        val custom = runCatching {
            android.provider.Settings.Global.getString(contentResolver, "device_name")
        }.getOrNull()?.trim()
        if (!custom.isNullOrEmpty()) return custom
        return android.os.Build.MODEL?.trim().takeIf { !it.isNullOrEmpty() } ?: "Android"
    }

    private fun prepareImageBytesForSend(uri: Uri): ByteArray? {
        val maxBytes = 16 * 1024 * 1024
        val raw = contentResolver.openInputStream(uri)?.use { stream ->
            val data = ByteArrayOutputStream()
            val chunk = ByteArray(65536)
            while (true) {
                val count = stream.read(chunk)
                if (count < 0) break
                if (data.size() + count > 48 * 1024 * 1024) {
                    error(getString(R.string.android_image_too_large))
                }
                data.write(chunk, 0, count)
            }
            data.toByteArray()
        } ?: return null
        if (raw.isEmpty()) return null

        val dims = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(raw, 0, raw.size, dims)
        if (dims.outWidth <= 0 || dims.outHeight <= 0) return null

        val mime = (dims.outMimeType ?: contentResolver.getType(uri) ?: "").lowercase()
        val nativelySupported = mime in setOf(
            "image/png", "image/jpeg", "image/webp", "image/gif", "image/bmp", "image/x-icon", "image/vnd.microsoft.icon"
        )
        if (nativelySupported && dims.outWidth <= 4096 && dims.outHeight <= 4096 && raw.size <= maxBytes) {
            return raw
        }

        // Transcode HEIC/HEIF/AVIF or downscale >4096px / >16MiB camera photos to JPEG
        var sample = 1
        val maxDim = maxOf(dims.outWidth, dims.outHeight)
        while (maxDim / sample > 4096) sample *= 2
        val decodeOpts = BitmapFactory.Options().apply { inSampleSize = sample }
        val decoded = BitmapFactory.decodeByteArray(raw, 0, raw.size, decodeOpts) ?: return null
        val scaled = if (decoded.width > 4096 || decoded.height > 4096) {
            val scale = 4096f / maxOf(decoded.width, decoded.height)
            val w = maxOf(1, (decoded.width * scale).toInt())
            val h = maxOf(1, (decoded.height * scale).toInt())
            android.graphics.Bitmap.createScaledBitmap(decoded, w, h, true).also {
                if (it != decoded) decoded.recycle()
            }
        } else {
            decoded
        }
        try {
            for (q in intArrayOf(90, 80, 68)) {
                val out = ByteArrayOutputStream()
                scaled.compress(android.graphics.Bitmap.CompressFormat.JPEG, q, out)
                val outBytes = out.toByteArray()
                if (outBytes.size <= maxBytes) return outBytes
            }
            error(getString(R.string.android_image_too_large))
        } finally {
            scaled.recycle()
        }
    }

    private fun handleShare(intent: Intent) {
        val action = intent.action
        if (action == Intent.ACTION_VIEW) {
            val data = intent.data
            if (data != null && data.scheme == "icopy" && data.host == "pair") {
                val ip = data.getQueryParameter("ip")?.trim().orEmpty()
                val pin = data.getQueryParameter("pin")?.filter { it.isDigit() }.orEmpty()
                val name = data.getQueryParameter("name")?.trim().orEmpty().ifBlank { ip }
                if (ip.isNotEmpty() && pin.length == 6) {
                    showToast(if (isVietnamese()) "Đang ghép qua mã QR với $name…" else "Pairing via QR with $name…")
                    connectPinToHost(ip, name, pin)
                } else {
                    showToast(if (isVietnamese()) "Mã QR ghép nối ICOPY không hợp lệ" else "Invalid ICOPY pairing QR code")
                }
                return
            }
        }
        if (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE) return
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        val uri = if (action == Intent.ACTION_SEND_MULTIPLE) {
            IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)?.firstOrNull()
                ?: intent.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri
        } else {
            IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                ?: intent.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri
        }
        if (text == null && uri == null) {
            showToast(getString(R.string.android_unsupported_share))
            return
        }
        worker.execute {
            val prepared = runCatching {
                if (uri != null) {
                    require(uri.scheme == "content") { getString(R.string.android_need_content_uri) }
                    val imgBytes = prepareImageBytesForSend(uri)
                    if (imgBytes != null) {
                        Pair<String?, String?>(Base64.encodeToString(imgBytes, Base64.NO_WRAP), null)
                    } else if (!text.isNullOrBlank()) {
                        Pair<String?, String?>(null, text)
                    } else {
                        error(
                            if (isVietnamese()) "Hiện ICOPY chỉ hỗ trợ gửi văn bản, liên kết và ảnh (≤ 16 MiB); chưa hỗ trợ video/file khác"
                            else "ICOPY currently supports text, links, and images (≤ 16 MiB); videos/other files are not supported yet"
                        )
                    }
                } else {
                    Pair<String?, String?>(null, text)
                }
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                val (imageB64, sendText) = prepared.getOrElse { err ->
                    showToast(err.message ?: getString(R.string.android_unsupported_share))
                    return@runOnUiThread
                }
                val sendToPeer: (String) -> Unit = { peer ->
                    worker.execute {
                        val result = runCatching {
                            val args = JSONObject().put("peer", peer)
                            if (imageB64 != null) {
                                args.put("image", imageB64)
                            } else {
                                args.put("text", sendText)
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
                        else -> showDevicePickerModal(
                            ids,
                            allowAll = true,
                            onSelect = { sendToPeer(it) },
                            onSelectAll = { ids.forEach { sendToPeer(it) } }
                        )
                    }
                }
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
            image.setOnClickListener { showZoomedImage(bytes) }
            preview.text = "${getString(R.string.android_received_image)} (${dimensions.outWidth}×${dimensions.outHeight} · $kb KiB)"
            recordHistory(id, "image", "in", "${dimensions.outWidth}×${dimensions.outHeight} · $kb KiB", null, bytes, thumbBmp)
            setTransientStatus(if (isVietnamese()) "● Đã nhận ảnh mới" else "● Image received")
        } else if (kind == "video") {
            val dir = File(cacheDir, "shared").apply { mkdirs() }
            val diskPath = offer.optString("file_path", "")
            val outFile = File(dir, "icopy_video_${System.currentTimeMillis()}.mp4")
            val totalBytes: Long
            if (diskPath.isNotEmpty() && File(diskPath).exists()) {
                val src = File(diskPath)
                totalBytes = src.length()
                if (!src.renameTo(outFile)) {
                    src.inputStream().use { inp -> outFile.outputStream().use { out -> inp.copyTo(out, 256 * 1024) } }
                    src.delete()
                }
            } else {
                val bytes = Base64.decode(value, Base64.DEFAULT)
                totalBytes = bytes.size.toLong()
                runCatching { outFile.writeBytes(bytes) }
            }
            val sizeLbl = formatFileSize(totalBytes)
            val thumbBmp = runCatching {
                val mmr = android.media.MediaMetadataRetriever()
                mmr.setDataSource(outFile.absolutePath)
                val frame = mmr.getFrameAtTime(0)
                mmr.release()
                frame
            }.getOrNull()
            latestImageBytes = null
            lastSyncedText = outFile.absolutePath
            if (thumbBmp != null) {
                image.visibility = View.VISIBLE
                image.setImageBitmap(thumbBmp)
                image.setOnClickListener { showVideoPlayerDialog(outFile.absolutePath) }
            } else {
                image.visibility = View.GONE
                image.setImageDrawable(null)
            }
            preview.text = if (isVietnamese()) "Đã nhận video ($sizeLbl)" else "Received video ($sizeLbl)"
            recordHistory(id, "video", "in", "Video · $sizeLbl", outFile.absolutePath, null, thumbBmp)
            setTransientStatus(if (isVietnamese()) "● Đã nhận video mới" else "● Video received")
        } else if (kind == "file") {
            val rawName = offer.optString("filename", "file.bin").ifBlank { "file.bin" }
            val safeName = rawName.replace(Regex("[^a-zA-Z0-9._\\- ]"), "_").trim().trimStart('.').ifBlank { "file.bin" }
            val dir = File(cacheDir, "shared").apply { mkdirs() }
            val outFile = File(dir, safeName)
            val diskPath = offer.optString("file_path", "")
            val totalBytes: Long
            if (diskPath.isNotEmpty() && File(diskPath).exists()) {
                val src = File(diskPath)
                totalBytes = src.length()
                if (!src.renameTo(outFile)) {
                    src.inputStream().use { inp -> outFile.outputStream().use { out -> inp.copyTo(out, 256 * 1024) } }
                    src.delete()
                }
            } else {
                val bytes = Base64.decode(value, Base64.DEFAULT)
                totalBytes = bytes.size.toLong()
                runCatching { outFile.writeBytes(bytes) }
            }
            val sizeLabel = formatFileSize(totalBytes)
            latestImageBytes = null
            lastSyncedText = outFile.absolutePath
            image.visibility = View.GONE
            image.setImageDrawable(null)
            preview.text = if (isVietnamese()) "Đã nhận file: $safeName ($sizeLabel)" else "Received file: $safeName ($sizeLabel)"
            recordHistory(id, "file", "in", "$safeName · $sizeLabel", outFile.absolutePath)
            setTransientStatus(if (isVietnamese()) "● Đã nhận file mới" else "● File received")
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

    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == 43731 && resultCode == RESULT_OK && data != null) {
            val clip = data.clipData
            if (clip != null && clip.itemCount > 0) {
                for (i in 0 until clip.itemCount) {
                    clip.getItemAt(i)?.uri?.let { sendPickedFileUri(it) }
                }
            } else {
                data.data?.let { sendPickedFileUri(it) }
            }
        }
    }

    private fun openOrShareFile(filePath: String) {
        val file = File(filePath)
        if (!file.exists()) {
            showToast(if (isVietnamese()) "Không tìm thấy file." else "File not found.")
            return
        }
        val ext = file.extension.lowercase()
        val imgExts = setOf("png", "jpg", "jpeg", "webp", "gif", "bmp", "ico")
        val vidExts = setOf("mp4", "m4v", "mov", "webm", "mkv", "3gp")
        if (ext in imgExts) {
            runCatching { showZoomedImage(file.readBytes()) }
            return
        }
        if (ext in vidExts) {
            showVideoPlayerDialog(file.absolutePath)
            return
        }

        val mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)
            ?: when (ext) {
                "pdf" -> "application/pdf"
                "txt", "md", "json", "csv", "log", "xml", "yaml", "yml", "toml",
                "js", "ts", "rs", "py", "kt", "swift", "java", "c", "cpp", "h", "sh", "sql", "css", "html", "ini", "conf" -> "text/plain"
                "mp3" -> "audio/mpeg"
                "m4a" -> "audio/mp4"
                "wav" -> "audio/wav"
                "ogg" -> "audio/ogg"
                "zip" -> "application/zip"
                else -> "*/*"
            }
        val textExts = setOf(
            "txt", "md", "json", "csv", "log", "xml", "yaml", "yml", "toml",
            "js", "mjs", "ts", "tsx", "jsx", "rs", "py", "kt", "swift", "java",
            "c", "cpp", "h", "sh", "sql", "css", "html", "htm", "ini", "conf"
        )
        val sizeText = if (file.length() >= 1024 * 1024) {
            String.format("%.2f MiB", file.length() / (1024.0 * 1024.0))
        } else {
            "${(file.length() + 1023) / 1024} KiB"
        }

        val launchExternalView: () -> Unit = {
            runCatching {
                val uri = FileProvider.getUriForFile(this, "$packageName.images", file)
                val viewIntent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(uri, mime)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                startActivity(Intent.createChooser(viewIntent, file.name))
            }.onFailure {
                showToast(
                    if (isVietnamese()) "Không có ứng dụng nào mở được định dạng .${ext.ifEmpty { "bin" }}"
                    else "No app installed to open .${ext.ifEmpty { "bin" }} files"
                )
            }
        }
        val launchShare: () -> Unit = {
            runCatching {
                val uri = FileProvider.getUriForFile(this, "$packageName.images", file)
                val share = Intent(Intent.ACTION_SEND).apply {
                    type = mime
                    putExtra(Intent.EXTRA_STREAM, uri)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                startActivity(Intent.createChooser(share, file.name))
            }
        }

        styledModal(file.name, null) { content, dialog ->
            content.addView(TextView(this@PhoneActivity).apply {
                text = "${ext.ifEmpty { "FILE" }.uppercase()} · $sizeText"
                textSize = 12f
                setTextColor(Color.parseColor("#64748B"))
                setPadding(0, 0, 0, dp(10))
            })
            if (ext in textExts && file.length() <= 2 * 1024 * 1024) {
                val snippet = runCatching {
                    val bytes = file.inputStream().use { ins ->
                        val cap = minOf(file.length().toInt(), 256 * 1024)
                        val buf = ByteArray(cap)
                        var off = 0
                        while (off < cap) {
                            val r = ins.read(buf, off, cap - off)
                            if (r <= 0) break
                            off += r
                        }
                        String(buf, 0, off, Charsets.UTF_8)
                    }
                    if (file.length() > 256 * 1024) "$bytes\n\n…" else bytes
                }.getOrDefault("")
                content.addView(ScrollView(this@PhoneActivity).apply {
                    background = roundedBg(Color.parseColor("#F1F5F9"), 14)
                    setPadding(dp(12), dp(10), dp(12), dp(10))
                    val maxH = (resources.displayMetrics.heightPixels * 0.42f).toInt()
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(14) }
                    addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
                        if (v.height > maxH) v.layoutParams = v.layoutParams.apply { height = maxH }
                    }
                    addView(TextView(this@PhoneActivity).apply {
                        text = snippet
                        textSize = 12.5f
                        typeface = Typeface.MONOSPACE
                        setTextColor(Color.parseColor("#0F172A"))
                        setTextIsSelectable(true)
                    })
                })
            } else {
                content.addView(TextView(this@PhoneActivity).apply {
                    text = if (isVietnamese()) "Bấm Mở để xem bằng ứng dụng trên máy hoặc Chia sẻ / Lưu file."
                    else "Tap Open to view with an installed app, or Share / Save this file."
                    textSize = 13f
                    setTextColor(Color.parseColor("#475569"))
                    background = roundedBg(Color.parseColor("#F8FAFC"), 14, Color.parseColor("#E2E8F0"))
                    setPadding(dp(14), dp(14), dp(14), dp(14))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { bottomMargin = dp(14) }
                })
            }
            val btnRow = LinearLayout(this@PhoneActivity).apply {
                orientation = LinearLayout.HORIZONTAL
            }
            btnRow.addView(pillButton(
                if (isVietnamese()) "Mở" else "Open",
                gradientBg(Color.parseColor("#2563EB"), Color.parseColor("#3B82F6"), 12),
                Color.WHITE,
                R.drawable.ic_btn_open
            ) {
                dialog.dismiss()
                launchExternalView()
            }.apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    .apply { marginEnd = dp(8) }
            })
            btnRow.addView(pillButton(
                if (isVietnamese()) "Chia sẻ" else "Share",
                roundedBg(Color.parseColor("#EFF6FF"), 12),
                Color.parseColor("#1D4ED8"),
                R.drawable.ic_btn_share
            ) {
                dialog.dismiss()
                launchShare()
            }.apply {
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    .apply { marginEnd = dp(8) }
            })
            btnRow.addView(pillButton(
                getString(R.string.android_close),
                roundedBg(Color.parseColor("#F1F5F9"), 12),
                Color.parseColor("#334155"),
                R.drawable.ic_btn_close
            ) { dialog.dismiss() }.apply {
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
                )
            })
            content.addView(btnRow)
        }
    }

    private data class DisplayTransferRow(
        val id: String,
        val isRust: Boolean,
        val direction: String,
        val label: String,
        val pct: Int,
    )

    private fun refreshTransferJobsUi(rustList: JSONArray? = null) {
        val rows = ArrayList<DisplayTransferRow>()
        val rustSendLabels = HashSet<String>()
        if (rustList != null) {
            for (k in 0 until rustList.length()) {
                val t = rustList.optJSONObject(k) ?: continue
                val dir = t.optString("direction", "send")
                val name = t.optString("label", "file")
                if (dir == "send") rustSendLabels.add(name)
                val done = t.optLong("bytes_done", 0L)
                val tot = t.optLong("bytes_total", 1L).coerceAtLeast(1L)
                val pct = t.optInt("percent", ((done * 100) / tot).toInt()).coerceIn(0, 100)
                val spd = t.optLong("speed_bps", 0L)
                val spdStr = if (spd >= 1_000_000L) {
                    String.format(" · %.1f MB/s", spd / 1_000_000.0)
                } else if (spd > 0L) {
                    " · ${spd / 1000} KB/s"
                } else ""
                val arrow = if (dir == "recv") "↓" else "↑"
                val peerName = t.optString("peer_name", "")
                val peerPrefix = if (peerName.isNotEmpty()) "$peerName · " else ""
                rows.add(
                    DisplayTransferRow(
                        id = t.optString("id"),
                        isRust = true,
                        direction = dir,
                        label = "$arrow $peerPrefix$name · ${formatFileSize(done)} / ${formatFileSize(tot)}$spdStr",
                        pct = pct,
                    )
                )
            }
        }
        for (job in localSendJobs.values) {
            if (job.inRust && rustSendLabels.contains(job.filename)) continue
            rows.add(
                DisplayTransferRow(
                    id = job.id,
                    isRust = false,
                    direction = "send",
                    label = "↑ ${job.label}",
                    pct = job.pct.coerceIn(0, 100),
                )
            )
        }

        runOnUiThread {
            if (isFinishing || isDestroyed || !::sendProgressWrap.isInitialized || !::transferJobsList.isInitialized) return@runOnUiThread
            if (rows.isEmpty()) {
                sendProgressWrap.visibility = View.GONE
                transferJobsList.removeAllViews()
                return@runOnUiThread
            }
            sendProgressWrap.visibility = View.VISIBLE
            transferJobsList.removeAllViews()
            if (rows.size >= 2) {
                val hdr = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    setPadding(0, 0, 0, dp(5))
                }
                hdr.addView(TextView(this).apply {
                    text = if (isVietnamese()) "Đang truyền ${rows.size} tác vụ" else "${rows.size} active transfers"
                    textSize = 11f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#64748B"))
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                })
                hdr.addView(TextView(this).apply {
                    text = if (isVietnamese()) "Hủy tất cả" else "Cancel all"
                    textSize = 11f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#E11D48"))
                    background = roundedBg(Color.parseColor("#FFF1F2"), 99)
                    setPadding(dp(8), dp(2), dp(8), dp(2))
                    setOnClickListener { cancelAllTransferJobs() }
                })
                transferJobsList.addView(hdr)
            }
            rows.forEachIndexed { idx, row ->
                val item = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { if (idx > 0) topMargin = dp(6) }
                }
                val topRow = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                }
                val accent = if (row.direction == "recv") Color.parseColor("#059669") else Color.parseColor("#2563EB")
                topRow.addView(TextView(this).apply {
                    text = row.label
                    textSize = 11.5f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#0F172A"))
                    maxLines = 1
                    ellipsize = TextUtils.TruncateAt.END
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                        .apply { marginEnd = dp(8) }
                })
                topRow.addView(TextView(this).apply {
                    text = "${row.pct}%"
                    textSize = 11.5f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(accent)
                })
                topRow.addView(TextView(this).apply {
                    text = if (isVietnamese()) "Hủy" else "Cancel"
                    textSize = 11f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.parseColor("#E11D48"))
                    background = roundedBg(Color.parseColor("#FFF1F2"), 99)
                    setPadding(dp(8), dp(2), dp(8), dp(2))
                    layoutParams = LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT
                    ).apply { marginStart = dp(8) }
                    setOnClickListener { cancelSingleTransferJob(row.id, row.isRust) }
                })
                val bar = android.widget.ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
                    max = 100
                    progress = row.pct
                    progressTintList = android.content.res.ColorStateList.valueOf(accent)
                    progressBackgroundTintList = android.content.res.ColorStateList.valueOf(Color.parseColor("#CBD5E1"))
                    layoutParams = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(5))
                        .apply { topMargin = dp(4) }
                }
                item.addView(topRow)
                item.addView(bar)
                transferJobsList.addView(item)
            }
        }
    }

    private fun ensureTransferPoller() {
        if (!transferPollRunning.compareAndSet(false, true)) return
        Thread {
            try {
                var emptyTicks = 0
                while (!isFinishing && !isDestroyed) {
                    val list = runCatching { Native.request(this, "transfers") as? JSONArray }.getOrNull()
                    val rustCount = list?.length() ?: 0
                    refreshTransferJobsUi(list)
                    if (rustCount == 0 && localSendJobs.isEmpty()) {
                        emptyTicks++
                        if (emptyTicks >= 3) break
                    } else {
                        emptyTicks = 0
                    }
                    try { Thread.sleep(250) } catch (_: InterruptedException) { break }
                }
            } finally {
                transferPollRunning.set(false)
            }
        }.apply { isDaemon = true; start() }
    }

    private fun formatFileSize(bytes: Long): String = when {
        bytes >= 1024L * 1024L * 1024L -> String.format("%.2f GiB", bytes / (1024.0 * 1024.0 * 1024.0))
        bytes >= 1024L * 1024L -> String.format("%.1f MiB", bytes / (1024.0 * 1024.0))
        else -> "${maxOf(1L, (bytes + 1023) / 1024)} KiB"
    }

    private fun cancelSingleTransferJob(id: String, isRust: Boolean) {
        if (isRust) {
            Thread {
                runCatching { Native.request(this, "cancel_transfer", JSONObject().put("id", id)) }
            }.start()
        } else {
            localSendJobs[id]?.cancelFlag?.set(true)
        }
        showToast(if (isVietnamese()) "Đã hủy tác vụ truyền" else "Transfer cancelled")
    }

    private fun cancelAllTransferJobs() {
        for (job in localSendJobs.values) job.cancelFlag.set(true)
        Thread {
            runCatching {
                val list = Native.request(this, "transfers") as? JSONArray ?: return@runCatching
                for (i in 0 until list.length()) {
                    val t = list.optJSONObject(i) ?: continue
                    Native.request(this, "cancel_transfer", JSONObject().put("id", t.optString("id")))
                }
            }
        }.start()
        showToast(if (isVietnamese()) "Đã hủy tất cả tác vụ" else "All transfers cancelled")
    }

    private fun sendPickedFileUri(uri: Uri) {
        val jobId = "local-${System.nanoTime()}"
        val job = LocalSendJob(
            id = jobId,
            filename = "file.bin",
            label = if (isVietnamese()) "Đang chuẩn bị file…" else "Preparing file…",
            pct = 0,
        )
        localSendJobs[jobId] = job
        status.text = if (isVietnamese()) "● Đang chuẩn bị gửi file..." else "● Preparing to send file..."
        refreshTransferJobsUi()
        ensureTransferPoller()

        transferPool.execute {
            var tmpFile: File? = null
            var directPfd: android.os.ParcelFileDescriptor? = null
            val res = runCatching {
                var filename = "file.bin"
                var totalSize = -1L
                contentResolver.query(
                    uri,
                    arrayOf(android.provider.OpenableColumns.DISPLAY_NAME, android.provider.OpenableColumns.SIZE),
                    null,
                    null,
                    null
                )?.use { c ->
                    if (c.moveToFirst()) {
                        val n = c.getString(0)
                        if (!n.isNullOrBlank()) filename = n
                        if (!c.isNull(1)) totalSize = c.getLong(1)
                    }
                }
                job.filename = filename
                job.label = if (isVietnamese()) "Đang chuẩn bị $filename…" else "Preparing $filename…"
                val mime = contentResolver.getType(uri).orEmpty()

                // Fast zero-copy path: for local seekable files, pass /proc/self/fd/<fd> directly
                // to Rust so 1+ GiB files never get duplicated into cacheDir before sending.
                var sendPath: String? = null
                var readTotal = 0L
                val isSmallImage = mime.startsWith("image/") && totalSize in 1L..(16L * 1024L * 1024L)
                if (!isSmallImage) {
                    val pfd = runCatching { contentResolver.openFileDescriptor(uri, "r") }.getOrNull()
                    if (pfd != null) {
                        val fdPath = "/proc/self/fd/${pfd.fd}"
                        val stSize = runCatching { pfd.statSize }.getOrDefault(-1L)
                        if (stSize > 0L && File(fdPath).canRead()) {
                            directPfd = pfd
                            sendPath = fdPath
                            readTotal = stSize
                        } else {
                            runCatching { pfd.close() }
                        }
                    }
                }

                if (sendPath == null) {
                    val input = runCatching { contentResolver.openInputStream(uri) }.getOrNull()
                        ?: runCatching { contentResolver.openTypedAssetFileDescriptor(uri, "*/*", null)?.createInputStream() }.getOrNull()
                        ?: error(
                            if (isVietnamese()) "Không thể đọc file này (hãy chọn file đã tải về máy)."
                            else "Cannot read this file (please choose a local downloaded file)."
                        )

                    // Fallback for virtual/cloud documents: stream to temp file with 2 MiB buffer.
                    val stage = File(cacheDir, "icopy_upload_${System.currentTimeMillis()}_${jobId.hashCode()}.tmp")
                    tmpFile = stage
                    input.use { stream ->
                        stage.outputStream().buffered(2 * 1024 * 1024).use { out ->
                            val buf = ByteArray(2 * 1024 * 1024)
                            var lastUiMs = 0L
                            while (true) {
                                if (job.cancelFlag.get()) {
                                    error(if (isVietnamese()) "Đã hủy gửi file" else "Transfer cancelled")
                                }
                                val count = stream.read(buf)
                                if (count < 0) break
                                out.write(buf, 0, count)
                                readTotal += count
                                val now = System.currentTimeMillis()
                                if (now - lastUiMs >= 150 || readTotal == totalSize) {
                                    lastUiMs = now
                                    job.pct = if (totalSize > 0) ((readTotal * 10) / totalSize).toInt().coerceIn(1, 10) else 5
                                    job.label = if (isVietnamese()) "Đang đọc $filename · ${formatFileSize(readTotal)}"
                                    else "Reading $filename · ${formatFileSize(readTotal)}"
                                }
                            }
                            out.flush()
                        }
                    }
                    sendPath = stage.absolutePath
                }
                if (job.cancelFlag.get()) {
                    error(if (isVietnamese()) "Đã hủy gửi file" else "Transfer cancelled")
                }
                var sentImgBytes: ByteArray? = null
                var sentKind = if (mime.startsWith("video/")) "video" else "file"
                val payload = if (mime.startsWith("image/") && readTotal <= 16L * 1024L * 1024L && tmpFile != null) {
                    sentKind = "image"
                    val b = tmpFile!!.readBytes()
                    sentImgBytes = b
                    JSONObject().put("image", Base64.encodeToString(b, Base64.NO_WRAP))
                } else {
                    JSONObject()
                        .put("file_path", sendPath!!)
                        .put("filename", filename)
                        .put("kind", sentKind)
                }
                val peers = Native.request(this, "peers") as JSONArray
                val sentCounter = java.util.concurrent.atomic.AtomicInteger(0)
                val lastErrRef = java.util.concurrent.atomic.AtomicReference<Throwable?>(null)
                job.inRust = true
                job.pct = 10
                job.label = if (isVietnamese()) "Đang gửi $filename…" else "Sending $filename…"

                val peerCount = peers.length()
                if (peerCount > 0) {
                    val latch = java.util.concurrent.CountDownLatch(peerCount)
                    val payloadStr = payload.toString()
                    for (i in 0 until peerCount) {
                        val peer = peers.getString(i)
                        peerFanoutPool.execute {
                            try {
                                if (!job.cancelFlag.get()) {
                                    runCatching {
                                        Native.request(this, "send", JSONObject(payloadStr).put("peer", peer))
                                    }.onSuccess { sentCounter.incrementAndGet() }
                                     .onFailure { lastErrRef.set(it) }
                                }
                            } finally {
                                latch.countDown()
                            }
                        }
                    }
                    latch.await()
                }
                val sent = sentCounter.get()
                val lastErr = lastErrRef.get()
                if (job.cancelFlag.get()) {
                    error(if (isVietnamese()) "Đã hủy gửi file" else "Transfer cancelled")
                }
                if (peerCount > 0 && sent == 0 && lastErr != null) throw lastErr!!

                // Keep a local reference for History (Xem / Sao chép / thumbnail)
                var keptPath: String? = null
                var sentThumb: Bitmap? = null
                if (sentKind == "image" && sentImgBytes != null) {
                    val dims = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                    BitmapFactory.decodeByteArray(sentImgBytes, 0, sentImgBytes.size, dims)
                    val tOpts = BitmapFactory.Options().apply {
                        inSampleSize = maxOf(1, maxOf(dims.outWidth, dims.outHeight) / 120)
                    }
                    sentThumb = BitmapFactory.decodeByteArray(sentImgBytes, 0, sentImgBytes.size, tOpts)
                    tmpFile?.delete()
                } else if (tmpFile != null && tmpFile!!.exists()) {
                    val sharedDir = File(cacheDir, "shared").apply { mkdirs() }
                    val safeName = filename.replace(Regex("[^a-zA-Z0-9._\\- ]"), "_").ifBlank { "file.bin" }
                    val dest = File(sharedDir, "sent_${System.currentTimeMillis()}_$safeName")
                    if (tmpFile!!.renameTo(dest)) {
                        keptPath = dest.absolutePath
                    } else {
                        keptPath = tmpFile!!.absolutePath
                    }
                    if (sentKind == "video") {
                        sentThumb = runCatching {
                            val mmr = android.media.MediaMetadataRetriever()
                            mmr.setDataSource(keptPath)
                            val frame = mmr.getFrameAtTime(0)
                            mmr.release()
                            frame
                        }.getOrNull()
                    }
                } else {
                    tmpFile?.delete()
                }
                Triple(sent, filename, Pair(readTotal, Triple(sentKind, keptPath, Pair(sentImgBytes, sentThumb))))
            }
            localSendJobs.remove(jobId)
            runCatching { directPfd?.close() }
            refreshTransferJobsUi()
            runOnUiThread {
                if (!isFinishing && !isDestroyed) {
                    res.onSuccess { (count, name, extra) ->
                        val (sz, mediaInfo) = extra
                        val (sKind, sPath, imgPair) = mediaInfo
                        val (sImgBytes, sThumb) = imgPair
                        if (count == 0) {
                            showToast(getString(R.string.android_no_paired_devices))
                        } else {
                            val sizeStr = formatFileSize(sz)
                            recordHistory(
                                "out-${System.currentTimeMillis()}",
                                sKind,
                                "out",
                                "$name · $sizeStr",
                                sPath,
                                sImgBytes,
                                sThumb
                            )
                            setTransientStatus(
                                if (isVietnamese()) "Đã gửi $name tới $count thiết bị" else "Sent $name to $count device(s)",
                                toast = true
                            )
                        }
                    }.onFailure { err ->
                        val msg = if (job.cancelFlag.get() || err.message?.contains("cancel", ignoreCase = true) == true) {
                            if (isVietnamese()) "Đã hủy gửi file" else "Transfer cancelled"
                        } else {
                            err.message ?: "Error"
                        }
                        showToast(msg)
                    }
                }
            }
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
            if (kind == "file" || kind == "video") {
                val existingPath = lastSyncedText
                val file = if (existingPath != null && File(existingPath).exists()) {
                    File(existingPath)
                } else {
                    val bytes = Base64.decode(value, Base64.DEFAULT)
                    val dir = File(cacheDir, "shared").apply { mkdirs() }
                    val fileName = if (kind == "file") {
                        offer.optString("filename", "file.bin")
                            .replace(Regex("[^a-zA-Z0-9._\\- ]"), "_")
                            .trim().trimStart('.').ifBlank { "file.bin" }
                    } else {
                        "icopy_${offer.optString("id", "video").take(8)}.mp4"
                    }
                    File(dir, fileName).apply { if (!exists()) writeBytes(bytes) }
                }
                if (share) {
                    if (kind == "video") showVideoPlayerDialog(file.absolutePath) else openOrShareFile(file.absolutePath)
                } else {
                    val uri = FileProvider.getUriForFile(this, "$packageName.images", file)
                    lastSyncedText = "uri:$uri"
                    clipboard.setPrimaryClip(ClipData.newUri(contentResolver, "ICOPY", uri))
                    setTransientStatus(getString(R.string.android_done), toast = true)
                }
                return
            }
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
                "image/gif" -> "gif"
                "image/jpeg" -> "jpg"
                "image/webp" -> "webp"
                "image/bmp" -> "bmp"
                "image/x-icon", "image/vnd.microsoft.icon" -> "ico"
                else -> when {
                    bytes.size >= 6 && String(bytes, 0, 6, Charsets.US_ASCII).let { it == "GIF87a" || it == "GIF89a" } -> "gif"
                    bytes.size >= 4 && bytes[0] == 0.toByte() && bytes[1] == 0.toByte() && bytes[2] == 1.toByte() && bytes[3] == 0.toByte() -> "ico"
                    bytes.size >= 2 && bytes[0] == 'B'.code.toByte() && bytes[1] == 'M'.code.toByte() -> "bmp"
                    else -> "png"
                }
            }
            val directory = File(cacheDir, "shared").apply { mkdirs() }
            val existing = directory.listFiles()?.sortedByDescending { it.lastModified() }.orEmpty()
            existing.drop(20).forEach { it.delete() }
            val file = File(directory, "${offer.getString("id")}.$extension").apply { writeBytes(bytes) }
            val uri = FileProvider.getUriForFile(this, "$packageName.images", file)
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
