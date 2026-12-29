package local.upow.testnet1

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.BatteryManager
import android.graphics.Color
import android.graphics.Typeface
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import local.upow.testnet1.UiKit.Tone
import local.upow.testnet1.UiKit.banner
import local.upow.testnet1.UiKit.bodyText
import local.upow.testnet1.UiKit.buttonRow
import local.upow.testnet1.UiKit.card
import local.upow.testnet1.UiKit.cardTitle
import local.upow.testnet1.UiKit.dangerButton
import local.upow.testnet1.UiKit.divider
import local.upow.testnet1.UiKit.dp
import local.upow.testnet1.UiKit.kvRow
import local.upow.testnet1.UiKit.metricTile
import local.upow.testnet1.UiKit.monoBox
import local.upow.testnet1.UiKit.pill
import local.upow.testnet1.UiKit.primaryButton
import local.upow.testnet1.UiKit.rippleBg
import local.upow.testnet1.UiKit.roundedBg
import local.upow.testnet1.UiKit.secondaryButton
import local.upow.testnet1.UiKit.sectionLabel
import local.upow.testnet1.UiKit.styledInput
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileNotFoundException
import java.net.URL
import javax.net.ssl.HttpsURLConnection

class MainActivity : Activity() {
    private companion object {
        const val RECOVERY_FILE_REQUEST = 892
    }

    private val handler = Handler(Looper.getMainLooper())
    private val tabPages = mutableListOf<ScrollView>()
    private val tabButtons = mutableListOf<LinearLayout>()
    private var activeTab = 0

    // Top bar
    private lateinit var headerVpnPill: TextView

    private lateinit var profileSummaryText: TextView
    private lateinit var profileFeedback: TextView
    private lateinit var profileEditorWrap: LinearLayout
    private val accountViews = mutableListOf<View>()
    private lateinit var profileInput: EditText
    private lateinit var walletFeedbackBanner: LinearLayout
    private lateinit var walletFeedbackTitle: TextView
    private lateinit var walletFeedbackBody: TextView
    private lateinit var activeWalletCard: LinearLayout
    private lateinit var activeWalletLabel: TextView
    private lateinit var activeWalletAddr: TextView
    private lateinit var walletLabelInput: EditText
    private lateinit var walletPassInput: EditText
    private lateinit var walletCreateBtn: Button
    private lateinit var walletListContainer: LinearLayout
    private var activeWalletAddress: String = ""
    private var activeAccountId: String = ""
    private var walletAccounts: JSONArray = JSONArray()
    private var walletBusy = false
    private lateinit var walletSourceBanner: LinearLayout
    private lateinit var walletSourceBannerTitle: TextView
    private lateinit var walletSourceBannerBody: TextView
    private lateinit var walletBalance: TextView
    private lateinit var walletFreshness: TextView
    private var walletLastVerifiedLabel = ""
    private lateinit var walletHistory: LinearLayout
    private lateinit var paymentRecipient: EditText
    private lateinit var paymentAmount: EditText
    private lateinit var paymentSubmitTokenInput: EditText
    private lateinit var paymentPrepare: Button
    private lateinit var retryRemoteTxBtn: Button
    private lateinit var recoveryBackupBtn: Button
    private lateinit var recoveryImportBtn: Button
    private var walletReadEpoch = 0
    private var walletSnapshotTip = ""
    private var walletReadInFlight = false
    private var walletReadQueued = false
    private var lastRemoteSignedTxId = ""
    private var lastRemoteSignedRawHex = ""
    private var lastRemoteTxState = ""

    private lateinit var payoutInput: EditText
    private lateinit var useWalletAddrBtn: Button
    private lateinit var singleMinerCheck: CheckBox
    private val dutyChips = mutableListOf<Pair<Int, TextView>>()
    private var selectedDutyPct = 50
    private lateinit var minerWorkTokenInput: EditText
    private lateinit var minerSourceNote: TextView
    @Volatile private var remoteMinerActive = false
    private var remoteMinerThread: Thread? = null
    @Volatile private var remoteMinerAttempts = 0L
    @Volatile private var remoteMinerFound = 0L
    @Volatile private var remoteMinerAccepted = 0L
    @Volatile private var remoteMinerStale = 0L
    @Volatile private var remoteMinerHps = 0.0
    @Volatile private var remoteMinerStopReason = "—"
    @Volatile private var remoteMinerStateText = "idle"
    private lateinit var minerStateMetric: TextView
    private lateinit var minerHpsMetric: TextView
    private lateinit var minerAttemptsMetric: TextView
    private lateinit var minerBlocksMetric: TextView
    private lateinit var minerStaleMetric: TextView
    private lateinit var minerStopVal: TextView
    private lateinit var minerFeedback: TextView

    private lateinit var gatewayUrlInput: EditText
    private lateinit var gatewayTokenInput: EditText
    // State
    private var savedPeers: List<String> = emptyList()
    private var savedVpnMode: String = "tailscale_auto"
    private var savedOwnerLabel: String = "pilot-owner-pc"
    private var savedProfileVersion: Int = 0
    private var savedProfileSha: String = ""
    private val expectedPilotChainId = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf"
    private val expectedPilotGenesisId = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"
    @Volatile private var activeMinerSessionGen = 0L
    private var pollActive: Boolean = false

    private val pollTask = object : Runnable {
        override fun run() {
            if (!pollActive || isFinishing || isDestroyed) return
            if (activeTab == 0 && !walletBusy && !walletReadInFlight && gatewayUrlInput.text.isNotBlank() && profileEditorWrap.visibility != View.VISIBLE) refreshWalletChain()
            if (activeTab == 1) renderRemoteMinerSnapshot()
            handler.postDelayed(this, 5000L)
        }
    }
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        runCatching { WalletKeyProtector.reconcileOrphanedPending(this) }
        window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        try {
            val root = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setBackgroundColor(Color.parseColor(UiKit.CANVAS))
                layoutParams = ViewGroup.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
            }

            val topBar = buildTopBar()
            val contentFrame = FrameLayout(this).apply {
                layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f)
            }
            val bottomNav = buildBottomNav()

            tabPages.add(buildWalletTab())
            tabPages.add(buildMiningTab())
            tabPages.forEach { page ->
                contentFrame.addView(
                    page,
                    FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.MATCH_PARENT,
                    ),
                )
            }

            root.addView(topBar)
            root.addView(contentFrame)
            root.addView(bottomNav)

            applySafeInsets(root, topBar, contentFrame, bottomNav)
            setContentView(root)
            configureEdgeToEdge()
            runCatching { root.requestApplyInsets() }

            selectTab(0)
            loadWalletAccountsAsync(autoFillMining = true)
            walletSourceBanner.visibility = View.VISIBLE
            renderMinerSourceUI()

            window.decorView.post {
                if (!isFinishing && !isDestroyed) {
                    runCatching { restorePilotProfile() }
                        .onFailure { t -> showProfileFeedback("Profile load failed: ${t.message}", UiKit.NEG) }
                }
            }
        } catch (t: Throwable) {
            renderStartupError(t)
        }
    }

    private fun renderStartupError(t: Throwable) {
        val trace = runCatching {
            val sw = java.io.StringWriter()
            t.printStackTrace(java.io.PrintWriter(sw))
            sw.toString()
        }.getOrDefault("${t.javaClass.name}: ${t.message}")
        val msg = "${t.javaClass.simpleName} : ${t.message ?: "unknown error"}\n\n$trace"
        val scroll = ScrollView(this).apply {
            setBackgroundColor(Color.parseColor(UiKit.CANVAS))
        }
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(48), dp(20), dp(48))
        }
        col.addView(cardTitle("U-PoW startup error", UiKit.NEG))
        col.addView(
            bodyText(
                "An unexpected device error occurred. Copy the details below for support.",
                UiKit.MUTED,
                13f,
            ).apply { setPadding(0, dp(8), 0, dp(14)) },
        )
        col.addView(monoBox(msg))
        col.addView(
            primaryButton("Copy error") {
                copyText("U-PoW error", msg)
                Toast.makeText(this, "Error details copied.", Toast.LENGTH_SHORT).show()
            }.apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { topMargin = dp(14) }
            },
        )
        scroll.addView(col)
        setContentView(scroll)
    }

    override fun onResume() {
        super.onResume()
        if (!pollActive) {
            pollActive = true
            handler.post(pollTask)
        }
    }

    override fun onPause() {
        pollActive = false
        handler.removeCallbacks(pollTask)
        super.onPause()
    }

    override fun onStop() {
        super.onStop()
        if (remoteMinerActive) {
            stopRemoteMiner("app_backgrounded")
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt("active_tab", activeTab)
    }

    override fun onRestoreInstanceState(savedInstanceState: Bundle) {
        super.onRestoreInstanceState(savedInstanceState)
        val restored = savedInstanceState.getInt("active_tab", 0)
        if (restored in tabPages.indices) selectTab(restored)
    }

    override fun onDestroy() {
        pollActive = false
        handler.removeCallbacks(pollTask)
        super.onDestroy()
    }

    // -------------------------------------------------------------------------
    // Edge-to-edge & system panel safe area protection (API 26..36)
    // -------------------------------------------------------------------------
    private fun configureEdgeToEdge() {
        runCatching {
            @Suppress("DEPRECATION")
            window.statusBarColor = Color.TRANSPARENT
            @Suppress("DEPRECATION")
            window.navigationBarColor = Color.TRANSPARENT
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            runCatching {
                val lp = window.attributes
                lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                window.attributes = lp
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            runCatching {
                @Suppress("DEPRECATION")
                window.setDecorFitsSystemWindows(false)
            }
            window.decorView.post {
                runCatching {
                    window.insetsController?.setSystemBarsAppearance(
                        0,
                        WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                            WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS,
                    )
                }
            }
        } else {
            runCatching {
                @Suppress("DEPRECATION")
                window.decorView.systemUiVisibility = (
                    View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
                        View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                        View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                    )
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            runCatching { window.isNavigationBarContrastEnforced = false }
            runCatching {
                @Suppress("DEPRECATION")
                window.isStatusBarContrastEnforced = false
            }
        }
    }

    private fun applySafeInsets(
        root: View,
        topBar: View,
        contentFrame: View,
        bottomNav: View,
    ) {
        val barHPad = dp(16)
        val topExtra = dp(10)
        val bottomExtra = dp(8)
        root.setOnApplyWindowInsetsListener { _, insets ->
            runCatching {
                val topInset: Int
                val bottomSys: Int
                val imeBottom: Int
                val leftInset: Int
                val rightInset: Int

                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    val sys = insets.getInsets(
                        WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout(),
                    )
                    val ime = insets.getInsets(WindowInsets.Type.ime())
                    topInset = sys.top
                    bottomSys = sys.bottom
                    imeBottom = ime.bottom
                    leftInset = sys.left
                    rightInset = sys.right
                } else {
                    @Suppress("DEPRECATION")
                    topInset = insets.systemWindowInsetTop
                    @Suppress("DEPRECATION")
                    bottomSys = insets.systemWindowInsetBottom
                    imeBottom = 0
                    @Suppress("DEPRECATION")
                    leftInset = insets.systemWindowInsetLeft
                    @Suppress("DEPRECATION")
                    rightInset = insets.systemWindowInsetRight
                }

                val safeBottom = maxOf(bottomSys, imeBottom)
                topBar.setPadding(
                    leftInset + barHPad,
                    topInset + topExtra,
                    rightInset + barHPad,
                    dp(10),
                )
                contentFrame.setPadding(leftInset, 0, rightInset, 0)
                bottomNav.setPadding(
                    leftInset + dp(8),
                    dp(6),
                    rightInset + dp(8),
                    safeBottom + bottomExtra,
                )
            }
            insets
        }
    }

    private fun buildTopBar(): LinearLayout {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor(UiKit.BAR))
        }
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        val brandWrap = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        brandWrap.addView(android.widget.ImageView(this).apply {
            setImageResource(R.drawable.upow_mark)
            layoutParams = LinearLayout.LayoutParams(dp(32), dp(32)).apply { marginEnd = dp(10) }
        })
        brandWrap.addView(
            TextView(this).apply {
                text = "U-PoW"
                setTextColor(Color.parseColor(UiKit.TEXT))
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 19f)
                typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            },
        )
        brandWrap.addView(
            pill("testnet", UiKit.ACCENT_SOFT, UiKit.ACCENT, "#634331").apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { marginStart = dp(8) }
            },
        )
        headerVpnPill = pill("Connection", UiKit.RAISED, UiKit.TEXT, UiKit.LINE).apply {
            setOnClickListener {
                if (remoteMinerActive || walletBusy) {
                    android.widget.Toast.makeText(this@MainActivity, "Finish the current operation before changing connection.", android.widget.Toast.LENGTH_SHORT).show()
                    return@setOnClickListener
                }
                selectTab(0)
                profileEditorWrap.visibility = if (profileEditorWrap.visibility == View.VISIBLE) View.GONE else View.VISIBLE
                tabPages[0].scrollTo(0, 0)
            }
        }
        row.addView(brandWrap)
        row.addView(headerVpnPill)
        bar.addView(row)
        return bar
    }

    private fun buildBottomNav(): LinearLayout {
        val nav = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setBackgroundColor(Color.parseColor(UiKit.BAR))
            gravity = Gravity.CENTER_VERTICAL
        }
        val specs = listOf(
            "◈" to "Wallet",
            "✦" to "Miner",
        )
        specs.forEachIndexed { idx, (icon, label) ->
            val btn = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER
                isClickable = true
                isFocusable = true
                minimumHeight = dp(48)
                setPadding(dp(4), dp(6), dp(4), dp(6))
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                    marginStart = dp(2)
                    marginEnd = dp(2)
                }
                addView(
                    TextView(this@MainActivity).apply {
                        tag = "icon"
                        text = icon
                        setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
                        gravity = Gravity.CENTER
                    },
                )
                addView(
                    TextView(this@MainActivity).apply {
                        tag = "label"
                        text = label
                        setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
                        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                        maxLines = 2
                        ellipsize = TextUtils.TruncateAt.END
                        gravity = Gravity.CENTER
                        setPadding(0, dp(2), 0, 0)
                    },
                )
                if (idx == 1 && !BuildConfig.MINING_ENABLED) {
                    visibility = View.GONE
                }
                setOnClickListener { selectTab(idx) }
            }
            tabButtons.add(btn)
            nav.addView(btn)
        }
        return nav
    }

    private fun selectTab(index: Int) {
        if (index == 1 && !BuildConfig.MINING_ENABLED) {
            Toast.makeText(this, "On-device mining is excluded from the Play Store build.", Toast.LENGTH_SHORT).show()
            activeTab = 0
            return
        }
        activeTab = index
        tabPages.forEachIndexed { i, page ->
            page.visibility = if (i == index) View.VISIBLE else View.GONE
        }
        tabButtons.forEachIndexed { i, btn ->
            val selected = i == index
            btn.background = if (selected) {
                rippleBg(UiKit.ACCENT_SOFT, "#634331", 12, "#33FFB28A")
            } else {
                rippleBg(UiKit.BAR, null, 12, "#22FFFFFF")
            }
            val fg = Color.parseColor(if (selected) UiKit.ACCENT else UiKit.MUTED)
            (btn.findViewWithTag<TextView>("icon"))?.setTextColor(fg)
            (btn.findViewWithTag<TextView>("label"))?.setTextColor(fg)
        }
        if (index == 0 && activeAccountId.isNotEmpty()) refreshWalletChain()
    }

    private fun makeTabScroll(): Pair<ScrollView, LinearLayout> {
        val scroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = false
            clipToPadding = false
        }
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(14), dp(16), dp(24))
        }
        scroll.addView(
            col,
            ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ),
        )
        return scroll to col
    }

    // -------------------------------------------------------------------------
    // -------------------------------------------------------------------------

    private fun connectionPanel(): LinearLayout {
        val gCard = card()
        gCard.addView(cardTitle("Private gateway"))
        gCard.addView(bodyText("Use a trusted testnet HTTPS endpoint. Keys stay on this device.", UiKit.MUTED, 14f))
        gatewayUrlInput = styledInput("https://${BuildConfig.GATEWAY_HOST}", monospace = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(10); bottomMargin = dp(10) }
        }
        gatewayTokenInput = styledInput("Gateway read token (separate from submission and work tokens)", password = true)
        gatewayUrlInput.addTextChangedListener(object : android.text.TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun afterTextChanged(s: android.text.Editable?) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                walletReadEpoch++
                gatewayTokenInput.text.clear()
                if (::paymentSubmitTokenInput.isInitialized) paymentSubmitTokenInput.text.clear()
                if (::minerWorkTokenInput.isInitialized) minerWorkTokenInput.text.clear()
                if (::paymentPrepare.isInitialized) paymentPrepare.isEnabled = false
                if (::walletHistory.isInitialized) walletHistory.removeAllViews()
                if (::walletBalance.isInitialized) walletBalance.text = "Waiting for gateway"
                if (::walletFreshness.isInitialized) walletFreshness.text = ""
                walletLastVerifiedLabel = ""
            }
        })
        gatewayUrlInput.setText("https://${BuildConfig.GATEWAY_HOST}")
        gCard.addView(gatewayUrlInput)
        gCard.addView(gatewayTokenInput.apply { visibility = View.GONE })
        profileSummaryText = bodyText("No profile", UiKit.MUTED, 13f)
        profileFeedback = bodyText("", UiKit.ACCENT, 13f)
        profileInput = styledInput("Network profile (JSON)")
        gCard.addView(profileSummaryText)
        gCard.addView(profileInput)
        gCard.addView(secondaryButton("Import profile") { importProfile(profileInput.text.toString()) })
        gCard.addView(profileFeedback)
        gCard.addView(primaryButton("Done") {
            walletReadEpoch++
            profileEditorWrap.visibility = View.GONE
            refreshWalletChain()
        })
        return gCard.apply { visibility = View.GONE }
    }
    private fun buildWalletTab(): ScrollView {
        val (scroll, col) = makeTabScroll()

        profileEditorWrap = connectionPanel()

        walletFeedbackBanner = banner(Tone.INFO, "Info", "").apply { visibility = View.GONE }
        walletFeedbackTitle = walletFeedbackBanner.getChildAt(0) as TextView
        walletFeedbackBody = walletFeedbackBanner.getChildAt(1) as TextView
        col.addView(walletFeedbackBanner)

        // Active wallet card
        activeWalletCard = card()
        val awTop = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        activeWalletLabel = cardTitle("No address yet").apply {
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        awTop.addView(activeWalletLabel)
        awTop.addView(pill("ML-DSA-44 · Encrypted", UiKit.GREEN_BG, UiKit.GREEN, UiKit.GREEN_LINE))
        activeWalletCard.addView(awTop)

        activeWalletAddr = monoBox("Create your first U-PoW testnet address (ut21...) below.").apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(10); bottomMargin = dp(10) }
        }
        activeWalletCard.addView(activeWalletAddr)
        activeWalletCard.addView(
            buttonRow(
                primaryButton("Copy address") {
                    if (activeWalletAddress.isNotEmpty()) {
                        copyText("U-PoW address", activeWalletAddress)
                        showWalletFeedback(Tone.GREEN, "Copied", "Active ut21 address copied.")
                    } else {
                        showWalletFeedback(Tone.WARN, "No address", "Create an address below first.")
                    }
                },
                secondaryButton("Use for mining") {
                    if (activeWalletAddress.isNotEmpty()) {
                        payoutInput.setText(activeWalletAddress)
                        selectTab(1)
                        Toast.makeText(this, "Reward address sent to the mining tab.", Toast.LENGTH_SHORT).show()
                    } else {
                        showWalletFeedback(Tone.WARN, "No address", "Create an address below first.")
                    }
                },
            ),
        )
        col.addView(activeWalletCard)

        val funds = card("#30251F", "#513E32")
        funds.addView(cardTitle("Your balance"))
        walletSourceBanner = banner(
            Tone.WARN,
            "Gateway balance · Unverified",
            "Your selected testnet HTTPS gateway reports this balance.",
        ).apply { visibility = View.GONE }
        walletSourceBannerTitle = walletSourceBanner.getChildAt(0) as TextView
        walletSourceBannerBody = walletSourceBanner.getChildAt(1) as TextView

        walletBalance = bodyText("Select an account to view its balance.", UiKit.TEXT, 17f).apply {
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            setLineSpacing(dp(4).toFloat(), 1f)
            setPadding(0, dp(12), 0, dp(12))
        }
        funds.addView(walletBalance)
        walletFreshness = bodyText("", UiKit.MUTED, 12f)
        funds.addView(walletFreshness)
        funds.addView(walletSourceBanner)
        val transfer = card()
        funds.addView(primaryButton("Send") {
            transfer.visibility = if (transfer.visibility == View.VISIBLE) View.GONE else View.VISIBLE
        })
        paymentRecipient = styledInput("Recipient testnet address (ut21…)")
        paymentAmount = styledInput("Amount (UPOW)")
        paymentAmount.inputType = android.text.InputType.TYPE_CLASS_NUMBER or android.text.InputType.TYPE_NUMBER_FLAG_DECIMAL
        paymentSubmitTokenInput = styledInput("Gateway submission token (separate from read access)", password = true)
        transfer.addView(paymentRecipient)
        transfer.addView(paymentAmount)
        transfer.addView(paymentSubmitTokenInput.apply { visibility = View.GONE })
        paymentPrepare = primaryButton("Prepare transfer") { prepareWalletPayment() }.apply { isEnabled = false }
        transfer.addView(paymentPrepare)
        transfer.visibility = View.GONE
        funds.addView(transfer)
        retryRemoteTxBtn = secondaryButton("Resubmit the same transaction") { retryLastRemoteTx() }.apply {
            visibility = View.GONE
        }
        funds.addView(retryRemoteTxBtn)
        col.addView(funds, 0)
        col.addView(profileEditorWrap, 0)
        val recCard = card()
        recCard.addView(cardTitle("Backup and recovery"))
        recCard.addView(
            bodyText(
                "Restore with an encrypted wallet file or recovery code and its password. Keep both safe.",
                UiKit.MUTED,
                12f,
            ).apply { setPadding(0, dp(4), 0, dp(10)) },
        )
        recoveryBackupBtn = secondaryButton("Back up wallet") { showBackupRecoveryDialog() }
        recoveryImportBtn = secondaryButton("Import recovery code") { showImportRecoveryDialog() }
        recCard.addView(buttonRow(recoveryBackupBtn, recoveryImportBtn))
        recCard.addView(secondaryButton("Choose encrypted backup file") { chooseRecoveryFile() })
        val historyHeading = sectionLabel("Transfer history")
        col.addView(historyHeading)
        walletHistory = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        col.addView(walletHistory)
        col.addView(recCard)

        // Create new address card
        val cCard = card()
        cCard.addView(cardTitle("Create address"))
        cCard.addView(
            bodyText(
                "Your keys stay on this device. Choose a password or leave it blank to use Android Keystore. Back up your wallet after creation.",
                UiKit.MUTED,
                12f,
            ).apply { setPadding(0, dp(4), 0, dp(10)) },
        )
        walletLabelInput = styledInput("Account label (e.g. Phone 1)")
        walletPassInput = styledInput("Password (8+ characters, blank for Android Keystore)", password = true)
        cCard.addView(walletLabelInput)
        cCard.addView(walletPassInput)
        walletCreateBtn = primaryButton("+ Create address") { createWalletAccountAsync() }.apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        cCard.addView(walletCreateBtn)
        col.addView(cCard)

        // Saved accounts list
        val savedHeading = sectionLabel("Saved addresses")
        col.addView(savedHeading)
        walletListContainer = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        col.addView(walletListContainer)
        accountViews.addAll(listOf(funds, activeWalletCard, historyHeading, walletHistory, savedHeading, walletListContainer, recoveryBackupBtn))
        accountViews.forEach { it.visibility = View.GONE }
        col.removeView(cCard)
        col.addView(cCard, 1)

        return scroll
    }

    // -------------------------------------------------------------------------
    // -------------------------------------------------------------------------
    private fun buildMiningTab(): ScrollView {
        val (scroll, col) = makeTabScroll()

        col.addView(
            banner(
                Tone.WARN,
                "Solo mining · Keep the app open",
                "Mining uses a 128 MiB Argon2d workspace and can heat the CPU. It stops on screen lock, in the background, at 20% battery or below, or at 42°C or above.",
            ),
        )

        val cfgCard = card()
        cfgCard.addView(cardTitle("Solo mining · Reward address"))
        minerWorkTokenInput = styledInput("Work token (temporary and revocable)", password = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(6) }
        }
        cfgCard.addView(minerWorkTokenInput.apply { visibility = View.GONE })
        minerSourceNote = bodyText("", UiKit.MUTED, 11.5f).apply { setPadding(0, 0, 0, dp(8)) }
        cfgCard.addView(minerSourceNote)
        renderMinerSourceUI()
        payoutInput = styledInput("Reward address (ut21...)", monospace = true).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(10); bottomMargin = dp(8) }
        }
        cfgCard.addView(payoutInput)
        useWalletAddrBtn = secondaryButton("Use active wallet address") {
            if (activeWalletAddress.isNotEmpty()) {
                payoutInput.setText(activeWalletAddress)
                minerFeedback.text = "Active wallet address selected."
                minerFeedback.setTextColor(Color.parseColor(UiKit.GREEN))
            } else {
                selectTab(0)
                Toast.makeText(this, "Create an address in Wallet first.", Toast.LENGTH_SHORT).show()
            }
        }.apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(12) }
        }
        cfgCard.addView(useWalletAddrBtn)

        cfgCard.addView(bodyText("CPU duty cycle", UiKit.MUTED, 12f).apply { setPadding(0, 0, 0, dp(6)) })
        val chipRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(12) }
        }
        listOf(25, 50, 75).forEach { pct ->
            val chip = TextView(this).apply {
                text = when (pct) { 25 -> "Quiet 25%" ; 50 -> "Balanced 50%" ; else -> "High 75%" }
                gravity = Gravity.CENTER
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
                typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                setPadding(dp(10), dp(10), dp(10), dp(10))
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                    marginEnd = if (pct != 75) dp(8) else 0
                }
                setOnClickListener {
                    selectedDutyPct = pct
                    renderDutyChips()
                }
            }
            dutyChips.add(pct to chip)
            chipRow.addView(chip)
        }
        renderDutyChips()
        cfgCard.addView(chipRow)

        val checkWrap = LinearLayout(this).apply {
            background = roundedBg(UiKit.RAISED, UiKit.LINE, 12, 1)
            setPadding(dp(10), dp(8), dp(10), dp(8))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(12) }
        }
        singleMinerCheck = CheckBox(this).apply {
            text = "I authorize CPU use on this phone."
            setTextColor(Color.parseColor(UiKit.TEXT))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f)
        }
        checkWrap.addView(singleMinerCheck)
        cfgCard.addView(checkWrap)

        cfgCard.addView(
            buttonRow(
                primaryButton("Start miner") {
                    startRemoteMiner()
                },
                dangerButton("Stop") {
                    stopRemoteMiner("user_stop")
                },
            ),
        )
        minerFeedback = bodyText("", UiKit.MUTED, 12f).apply { setPadding(0, dp(8), 0, 0) }
        cfgCard.addView(minerFeedback)
        col.addView(cfgCard)

        // Telemetry grid
        col.addView(sectionLabel("Live telemetry"))
        minerStateMetric = TextView(this).apply { text = "idle" }
        minerHpsMetric = TextView(this).apply { text = "0.0 H/s" }
        minerAttemptsMetric = TextView(this).apply { text = "0" }
        minerBlocksMetric = TextView(this).apply { text = "0 / 0" }
        minerStaleMetric = TextView(this).apply { text = "0" }

        col.addView(
            buttonRow(
                metricTile("Status", minerStateMetric),
                metricTile("Session H/s", minerHpsMetric),
            ).apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(8) }
            },
        )
        col.addView(
            buttonRow(
                metricTile("Attempts", minerAttemptsMetric),
                metricTile("Found / accepted", minerBlocksMetric),
            ).apply {
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(10) }
            },
        )
        val stopCard = card()
        minerStopVal = TextView(this).apply { text = "—" }
        stopCard.addView(kvRow("Stale jobs", minerStaleMetric))
        stopCard.addView(kvRow("Last stop reason", minerStopVal))
        stopCard.addView(
            bodyText(
                "Session H/s measures this device. Explorer estimates the network hash rate separately.",
                UiKit.MUTED,
                11.5f,
            ).apply { setPadding(0, dp(6), 0, 0) },
        )
        col.addView(stopCard)

        return scroll
    }

    private fun renderDutyChips() {
        dutyChips.forEach { (pct, chip) ->
            val selected = pct == selectedDutyPct
            chip.background = roundedBg(
                if (selected) UiKit.ACCENT else UiKit.RAISED,
                if (selected) null else UiKit.LINE_STRONG,
                10,
                1,
            )
            chip.setTextColor(Color.parseColor(if (selected) UiKit.ACCENT_INK else UiKit.TEXT))
        }
    }

    // -------------------------------------------------------------------------
    // -------------------------------------------------------------------------
    private fun renderMinerSourceUI() {
        if (!::minerWorkTokenInput.isInitialized || !::minerSourceNote.isInitialized) return
        minerWorkTokenInput.visibility = View.GONE
        minerSourceNote.text = "Solo · Your phone computes the work. Accepted block rewards go to the selected address."
    }

    private fun restorePilotProfile() {
        val localProfile = File(filesDir, "pilot-profile.json")
        val saved = if (localProfile.isFile) runCatching { localProfile.readText() }.getOrNull() else null
        val bundled = try {
            assets.open("pilot-profile.json").bufferedReader().use { it.readText() }
        } catch (_: FileNotFoundException) {
            null
        }
        val raw = when {
            saved == null -> bundled
            bundled != null && isNewerPilotProfile(bundled, saved) -> bundled
            else -> saved
        } ?: run {
            profileSummaryText.text = "No saved profile. Paste a profile below."
            return
        }
        profileInput.setText(raw)
        importProfile(raw, auto = true)
    }

    private fun isNewerPilotProfile(bundled: String, saved: String): Boolean = runCatching {
        val next = JSONObject(bundled.trimStart('\uFEFF'))
        val current = JSONObject(saved.trimStart('\uFEFF'))
        // Always replace an obsolete chain/genesis profile on testnet reset!
        if (current.optString("expected_chain_id_hex") != expectedPilotChainId &&
            next.optString("expected_chain_id_hex") == expectedPilotChainId
        ) {
            return true
        }
        val identities = listOf("pilot_name", "network_profile", "expected_chain_id_hex", "expected_genesis_id_hex")
        identities.all { next.getString(it) == current.getString(it) } &&
            next.getInt("profile_version") > current.getInt("profile_version")
    }.getOrDefault(false)

    private fun importProfile(rawInput: String, auto: Boolean = false) {
        if (remoteMinerActive || walletBusy) return
        val raw = rawInput.trimStart('\uFEFF').trim()
        if (raw.isEmpty()) {
            showProfileFeedback("Paste upow-pilot-profile-v1 JSON.", UiKit.WARN)
            return
        }
        val obj = try {
            JSONObject(UpowNative.nativeValidatePilotProfile(raw))
        } catch (e: Throwable) {
            showProfileFeedback("Validation failed: ${e.message}", UiKit.NEG)
            return
        }
        if (!obj.optBoolean("ok", false)) {
            showProfileFeedback("Profile rejected: ${obj.optString("error")}", UiKit.NEG)
            return
        }
        val prof = obj.getJSONObject("profile")
        val peers = prof.optJSONArray("archive_peers") ?: JSONArray()
        val parsedPeers = mutableListOf<String>()
        for (i in 0 until peers.length()) {
            val p = peers.optString(i, "").trim()
            if (p.isNotEmpty() && !parsedPeers.contains(p)) parsedPeers.add(p)
        }
        val legacyPeer = prof.optString("archive_peer", "").trim()
        if (parsedPeers.isEmpty() && legacyPeer.isNotEmpty()) parsedPeers.add(legacyPeer)
        if (parsedPeers.isEmpty()) {
            showProfileFeedback("No archive peer in profile.", UiKit.NEG)
            return
        }
        savedPeers = parsedPeers
        savedVpnMode = prof.optString("vpn_mode", "tailscale_auto")
        savedOwnerLabel = prof.optString("owner_label", "pilot-owner-pc")
        savedProfileVersion = prof.optInt("profile_version", 1)
        savedProfileSha = obj.optString("profile_sha3_384", "")

        File(filesDir, "pilot-profile.json").writeText(raw)
        val gwUrl = prof.optString("gateway_https_url", "")
        if (gwUrl.isNotEmpty() && (!remoteMinerActive)) {
            if (gatewayUrlInput.text.toString().trim() != gwUrl) walletReadEpoch += 1
            gatewayUrlInput.setText(gwUrl)
        }
        profileSummaryText.text = "$savedOwnerLabel · v$savedProfileVersion · $savedVpnMode · ${savedPeers.size} archive peers\nSHA3: ${savedProfileSha.take(16)}…"
        showProfileFeedback("Profile loaded.", UiKit.GREEN)
        if (activeAccountId.isNotEmpty()) refreshWalletChain()
    }

    private fun showProfileFeedback(msg: String, colorHex: String) {
        profileFeedback.text = msg
        profileFeedback.setTextColor(Color.parseColor(colorHex))
        profileFeedback.visibility = View.VISIBLE
    }

    private fun cleanOptText(o: JSONObject, key: String, fallback: String): String {
        if (o.isNull(key)) return fallback
        val v = o.optString(key, "").trim()
        return if (v.isEmpty() || v.equals("null", ignoreCase = true)) fallback else v
    }

    private fun walletsDir(): File = File(filesDir, "wallets")

    private fun loadWalletAccountsAsync(autoFillMining: Boolean) {
        val wdir = walletsDir().absolutePath
        Thread {
            val raw = try {
                UpowNative.nativeListWalletAccounts(wdir)
            } catch (e: Throwable) {
                JSONObject().put("ok", false).put("error", e.message ?: "wallet error").toString()
            }
            handler.post {
                if (!isFinishing && !isDestroyed) {
                    applyWalletListJson(raw, autoFillMining)
                }
            }
        }.start()
    }

    private fun createWalletAccountAsync() {
        if (walletBusy) return
        val label = walletLabelInput.text.toString().trim()
        val manualPass = walletPassInput.text.toString()
        if (manualPass.isNotEmpty() && manualPass.length < 8) {
            showWalletFeedback(Tone.WARN, "Invalid password", "Enter at least 8 characters or leave the password blank.")
            return
        }
        walletBusy = true
        walletCreateBtn.isEnabled = false
        walletCreateBtn.text = "Creating…"

        val wdir = walletsDir().absolutePath
        Thread {
            val resRaw = try {
                val temporaryTag = "acct_" + System.currentTimeMillis()
                val pass = if (manualPass.isNotEmpty()) {
                    manualPass
                } else {
                    WalletKeyProtector.generateAndSealPassphrase(
                        this@MainActivity,
                        temporaryTag,
                    )
                }
                UpowNative.nativeCreateWalletAccount(wdir, label, pass).also { reply ->
                    val created = JSONObject(reply).optJSONObject("created")
                    if (manualPass.isEmpty() && created != null) {
                        WalletKeyProtector.bindAccount(this@MainActivity, temporaryTag, created.getString("id"))
                    }
                }
            } catch (e: Throwable) {
                JSONObject().put("ok", false).put("error", e.message ?: "could not create wallet").toString()
            }
            handler.post {
                walletBusy = false
                walletCreateBtn.isEnabled = true
                walletCreateBtn.text = "+ Create address"
                if (isFinishing || isDestroyed) return@post
                val obj = runCatching { JSONObject(resRaw) }.getOrNull()
                if (obj == null || !obj.optBoolean("ok", false)) {
                    val err = obj?.optString("error", "Unknown error") ?: resRaw
                    showWalletFeedback(Tone.NEG, "Address creation failed", err)
                } else {
                    walletLabelInput.setText("")
                    walletPassInput.setText("")
                    val created = obj.optJSONObject("created")
                    val createdLabel = created?.optString("label", "Account") ?: "Account"
                    val modeNote = if (manualPass.isNotEmpty()) {
                        "with your password"
                    } else {
                        "with a random password protected by Android Keystore"
                    }
                    applyWalletListJson(resRaw, autoFillMining = true)
                    showWalletFeedback(
                        Tone.GREEN,
                        "Address created",
                        "'$createdLabel' was encrypted on this device $modeNote.",
                    )
                }
            }
        }.start()
    }

    private fun switchWalletAccountAsync(accountId: String) {
        if (walletBusy) return
        walletBusy = true
        val wdir = walletsDir().absolutePath
        Thread {
            val raw = try {
                UpowNative.nativeSetActiveWalletAccount(wdir, accountId)
            } catch (e: Throwable) {
                JSONObject().put("ok", false).put("error", e.message ?: "could not switch accounts").toString()
            }
            handler.post {
                walletBusy = false
                if (!isFinishing && !isDestroyed) {
                    applyWalletListJson(raw, autoFillMining = false)
                }
            }
        }.start()
    }

    private fun applyWalletListJson(raw: String, autoFillMining: Boolean) {
        val obj = runCatching { JSONObject(raw) }.getOrNull() ?: return
        if (!obj.optBoolean("ok", false)) {
            showWalletFeedback(Tone.NEG, "Wallet error", obj.optString("error", "Unknown error"))
            return
        }
        val nextAccount = obj.optString("active_account_id", "")
        if (activeAccountId != nextAccount) {
            walletReadEpoch += 1
            walletReadQueued = false
            walletSnapshotTip = ""
            lastRemoteSignedTxId = ""
            lastRemoteSignedRawHex = ""
            lastRemoteTxState = ""
            retryRemoteTxBtn.visibility = View.GONE
            walletLastVerifiedLabel = ""
            walletFreshness.text = ""
            paymentPrepare.isEnabled = false
            walletHistory.removeAllViews()
            paymentRecipient.setText("")
            paymentAmount.setText("")
            walletBalance.text = "Loading the selected account balance…"
        }
        activeAccountId = nextAccount
        walletAccounts = obj.optJSONArray("accounts") ?: JSONArray()
        activeWalletAddress = ""
        var activeLabelText = "No address yet"

        walletListContainer.removeAllViews()
        if (walletAccounts.length() == 0) {
            walletListContainer.addView(
                card().apply {
                    addView(bodyText("Create your first address to get started.", UiKit.MUTED, 12.5f))
                },
            )
            useWalletAddrBtn.text = "Create wallet →"
        } else {
            for (i in 0 until walletAccounts.length()) {
                val acct = walletAccounts.getJSONObject(i)
                val id = acct.optString("id", "")
                val lbl = acct.optString("label", "Account ${i + 1}")
                val addr = acct.optString("address", "")
                val isActive = id == activeAccountId
                if (isActive) {
                    activeWalletAddress = addr
                    activeLabelText = lbl
                }
                walletListContainer.addView(buildWalletAccountRow(id, lbl, addr, isActive))
            }
            useWalletAddrBtn.text = "Use active wallet address"
            if (autoFillMining && payoutInput.text.isBlank() && activeWalletAddress.isNotEmpty()) {
                payoutInput.setText(activeWalletAddress)
            }
        }

        val hasWallet = activeWalletAddress.isNotEmpty()
        accountViews.forEach { it.visibility = if (hasWallet) View.VISIBLE else View.GONE }
        val creation = walletCreateBtn.parent as LinearLayout
        val container = creation.parent as LinearLayout
        val position = if (hasWallet) container.childCount - 1 else 1
        if (container.indexOfChild(creation) != position) {
            container.removeView(creation)
            container.addView(creation, position)
        }
        activeWalletLabel.text = activeLabelText
        activeWalletAddr.text = if (activeWalletAddress.isNotEmpty()) {
            activeWalletAddress
        } else {
            "Create your first U-PoW testnet address (ut21...) below."
        }
        if (activeAccountId.isNotEmpty()) refreshWalletChain()
    }

    private fun pendingTransfers(accountId: String): JSONArray = runCatching {
        JSONArray(getSharedPreferences("wallet_transfer_ids", MODE_PRIVATE).getString(accountId, "[]"))
    }.getOrDefault(JSONArray())

    private fun isAllowedTailscaleHttpsUrl(rawUrl: String): Boolean {
        return runCatching {
            val u = URL(rawUrl.trim())
            if (u.protocol.lowercase() != "https" || u.userInfo != null || u.query != null || u.ref != null) return false
            val h = u.host.lowercase()
            h == BuildConfig.GATEWAY_HOST && u.port in listOf(-1,443) && u.path in listOf("", "/")
        }.getOrDefault(false)
    }

    private fun java.io.InputStream.readGatewayText(): String = bufferedReader().use { reader ->
        val result = StringBuilder()
        val buffer = CharArray(8192)
        while (true) {
            val count = reader.read(buffer)
            if (count < 0) break
            require(result.length + count <= 4194304) { "Gateway response too large" }
            result.append(buffer, 0, count)
        }
        result.toString()
    }

    private fun openGatewayConnection(url: String): HttpsURLConnection =
        (URL(url).openConnection() as HttpsURLConnection).apply { instanceFollowRedirects = false }

    private fun refreshWalletChainRemote(id: String, epoch: Int) {
        val meta = (0 until walletAccounts.length()).map { walletAccounts.getJSONObject(it) }
            .firstOrNull { it.optString("id") == id }
        val ownerHex = meta?.optString("owner_hex", "").orEmpty()
        val base = gatewayUrlInput.text.toString().trim().trimEnd('/')
        val tok = gatewayTokenInput.text.toString().trim()
        if (ownerHex.length != 96) {
            walletReadInFlight = false
            walletFreshness.text = "Could not read the account owner ID."
            return
        }
        if (!isAllowedTailscaleHttpsUrl(base)) {
            walletReadInFlight = false
            paymentPrepare.isEnabled = false
            walletSourceBannerTitle.text = "REMOTE SOURCE REJECTED"
            walletSourceBannerBody.text = "Use an authorized testnet HTTPS endpoint."
            walletBalance.text = "Balance unavailable"
            walletFreshness.text = "Check your gateway in Connection."
            return
        }
        Thread {
            val result = runCatching {
                val conn = openGatewayConnection("$base/api/wallet/$ownerHex/summary")
                conn.connectTimeout = 4000
                conn.readTimeout = 4000
                if (tok.isNotEmpty()) conn.setRequestProperty("Authorization", "Bearer $tok")
                try {
                    val code = conn.responseCode
                    val raw = (if (code in 200..299) conn.inputStream else conn.errorStream)
                        ?.readGatewayText().orEmpty()
                    code to raw
                } finally {
                    conn.disconnect()
                }
            }
            handler.post {
                walletReadInFlight = false
                if (isFinishing || isDestroyed) return@post
                val queued = walletReadQueued
                walletReadQueued = false
                if (queued) refreshWalletChain()
                if (epoch != walletReadEpoch || id != activeAccountId ||
                    base != gatewayUrlInput.text.toString().trim().trimEnd('/')) return@post
                val pair = result.getOrNull()
                if (pair == null || pair.first !in 200..299) {
                    paymentPrepare.isEnabled = false
                    val reason = when {
                        pair?.first == 401 || pair?.first == 403 -> "Gateway read access denied. Check provider access."
                        pair?.first == 404 -> "Wallet API unavailable on this gateway."
                        result.exceptionOrNull() is javax.net.ssl.SSLException -> "Could not verify the gateway TLS certificate."
                        pair != null -> "Gateway returned HTTP ${pair.first}."
                        else -> "Gateway unreachable. Check your VPN."
                    }
                    if (walletLastVerifiedLabel.isEmpty()) walletBalance.text = "Balance unavailable."
                    walletFreshness.text = if (walletLastVerifiedLabel.isEmpty())
                        reason
                    else "Last balance ($walletLastVerifiedLabel) · $reason"
                    return@post
                }
                val body = runCatching { JSONObject(pair.second) }.getOrNull()
                val bal = body?.optJSONObject("balance")
                val totalBi = bal?.optString("total_atomic", "")?.toBigIntegerOrNull()
                val spendBi = bal?.optString("spendable_atomic", "")?.toBigIntegerOrNull()
                val immBi = bal?.optString("immature_atomic", "")?.toBigIntegerOrNull()
                if (body == null || bal == null || body.optBoolean("stale", true) ||
                    body.optString("owner_hex") != ownerHex ||
                    body.optString("chain_id") != expectedPilotChainId ||
                    body.optString("genesis_id") != expectedPilotGenesisId ||
                    totalBi == null || spendBi == null || immBi == null ||
                    totalBi < java.math.BigInteger.ZERO || spendBi < java.math.BigInteger.ZERO || immBi < java.math.BigInteger.ZERO) {
                    paymentPrepare.isEnabled = false
                    if (walletLastVerifiedLabel.isEmpty()) walletBalance.text = "Balance unavailable."
                    walletFreshness.text = "Could not verify the account, chain identity or balance response."
                    return@post
                }
                val remoteTip = body.optJSONObject("active_tip")
                val remoteH = remoteTip?.optLong("height", -1L) ?: -1L
                val remoteId = remoteTip?.optString("id", "").orEmpty()
                if (remoteH < 0 || !remoteId.matches(Regex("[a-fA-F0-9]{96}")) ||
                    spendBi > totalBi ||
                    totalBi.subtract(spendBi) != immBi) {
                    paymentPrepare.isEnabled = false
                    walletFreshness.text = "Inconsistent balance or block data · Last update may be stale"
                    return@post
                }
                val srcId = body.optString("source_node_id", "gateway")
                val srcRole = body.optString("source_role", "remote")
                val fetched = body.optString("fetched_at_utc", "—")
                walletSourceBanner.background = roundedBg(UiKit.WARN_BG, UiKit.WARN_LINE, 14, 1)
                walletSourceBannerTitle.text = "Reported by gateway · Unverified"
                walletSourceBannerTitle.setTextColor(Color.parseColor(UiKit.WARN))
                walletSourceBannerBody.text = "Source: $srcId ($srcRole) · Updated $fetched · Transactions based on remote outputs must be signed on this device."
                paymentPrepare.isEnabled = isAllowedTailscaleHttpsUrl(base) && activeAccountId.isNotEmpty()
                val fmtAtom = { s: String ->
                    runCatching { java.math.BigDecimal(s).movePointLeft(8).setScale(8).toPlainString() }.getOrDefault(s)
                }
                val lockedBi = TxJournalStore.pendingOutgoingTotal(this@MainActivity, expectedPilotChainId, id).min(spendBi)
                val availBi = spendBi.subtract(lockedBi)
                walletBalance.text = "Available ${fmtAtom(availBi.toString())} UPOW\n" +
                    "Immature ${fmtAtom(immBi.toString())} UPOW · Locked ${fmtAtom(lockedBi.toString())} UPOW\n" +
                    "Total ${fmtAtom(totalBi.toString())} UPOW · Block height $remoteH"
                walletLastVerifiedLabel = "Block height $remoteH, $fetched"
                walletFreshness.text = "Remote data ($srcId / $srcRole) · Not verified locally · $fetched"
                retryRemoteTxBtn.visibility = if (lastRemoteSignedRawHex.isNotEmpty() && lastRemoteTxState == "node_reached") View.VISIBLE else View.GONE
                walletHistory.removeAllViews()
                if (lastRemoteSignedTxId.isNotEmpty()) {
                    val stateLabel = when (lastRemoteTxState) {
                        "confirmed" -> "Confirmed in a block"
                        "mempool" -> "Pending in mempool (0 confirmations)"
                        "node_reached" -> "Reached node"
                        else -> lastRemoteTxState
                    }
                    walletHistory.addView(bodyText("Last remote transfer: $stateLabel · ${lastRemoteSignedTxId.take(18)}…", UiKit.INFO, 12f))
                }
                walletHistory.addView(bodyText("Recent activity from gateway (unverified)", UiKit.MUTED, 12f))
                val page = body.optJSONObject("recent_activity")?.takeIf {
                    it.optString("owner") == ownerHex && it.optString("tip_id") == remoteId &&
                        it.optLong("tip_height", -1L) == remoteH
                }
                val actArr = page?.optJSONArray("activity")
                if (actArr == null) {
                    walletHistory.addView(bodyText("This gateway cannot provide transaction history right now.", UiKit.MUTED, 12f))
                    return@post
                }
                val complete = page.optBoolean("history_complete", false) && page.isNull("next_offset")
                if (!complete) walletHistory.addView(bodyText("Recent activity · Partial history", UiKit.WARN, 12f))
                for (i in 0 until actArr.length()) {
                    val row = actArr.optJSONObject(i) ?: continue
                    val label = when (row.optString("kind")) {
                        "incoming" -> "Received"
                        "outgoing" -> "Sent"
                        "reward" -> "Block reward"
                        else -> "Transaction"
                    }
                    val txidRow = row.optString("txid")
                    if (txidRow == lastRemoteSignedTxId && txidRow.isNotEmpty()) lastRemoteTxState = "confirmed"
                    walletHistory.addView(bodyText(
                        "${label} · Net ${fmtAtom(row.optString("net_atomic", "0"))} UPOW · Block height ${row.optLong("height")} · ${txidRow.take(18)}…",
                        UiKit.TEXT,
                        12f,
                    ))
                }
                if (actArr.length() == 0 && complete) {
                    walletHistory.addView(bodyText("No transactions yet.", UiKit.MUTED, 12f))
                }
            }
        }.start()
    }

    private fun refreshWalletChain() {
        val id = activeAccountId
        if (id.isEmpty()) return
        val pm = getSystemService(Context.POWER_SERVICE) as? android.os.PowerManager
        if (pm != null && !pm.isInteractive) return
        if (walletReadInFlight) {
            walletReadQueued = true
            return
        }
        walletReadInFlight = true
        val epoch = walletReadEpoch
        refreshWalletChainRemote(id, epoch)
    }

    private fun prepareWalletPayment() {
        if (walletBusy || activeAccountId.isEmpty()) return
        val id = activeAccountId
        val recipient = paymentRecipient.text.toString().trim()
        val value = paymentAmount.text.toString().trim().replace(',', '.')
        val meta = (0 until walletAccounts.length()).map { walletAccounts.getJSONObject(it) }
            .firstOrNull { it.optString("id") == id } ?: return
        val ownerHex = meta.optString("owner_hex", "")
        val base = gatewayUrlInput.text.toString().trim().trimEnd('/')
        val readTok = gatewayTokenInput.text.toString().trim()
        val submitTok = paymentSubmitTokenInput.text.toString().trim()
        if (!isAllowedTailscaleHttpsUrl(base)) {
            showWalletFeedback(Tone.WARN, "Invalid gateway URL", "Only testnet HTTPS is supported.")
            return
        }
        walletBusy = true
        Thread {
            val reply = runCatching {
                val conn = openGatewayConnection("$base/api/wallet/$ownerHex/utxos")
                conn.connectTimeout = 5000
                conn.readTimeout = 5000
                if (readTok.isNotEmpty()) conn.setRequestProperty("Authorization", "Bearer $readTok")
                val code = conn.responseCode
                val raw = (if (code in 200..299) conn.inputStream else conn.errorStream)
                    ?.readGatewayText().orEmpty()
                if (code !in 200..299) error("Remote UTXO HTTP $code")
                val reservedJson = TxJournalStore.reservedOutpointsJson(this@MainActivity, expectedPilotChainId, id)
                JSONObject(
                    UpowNative.nativePrepareRemoteTransferWithReserved(
                        walletsDir().absolutePath, id, raw, recipient, value, reservedJson,
                    )
                )
            }.getOrElse { JSONObject().put("error", it.message ?: "Could not prepare remote draft.") }
            handler.post {
                walletBusy = false
                if (isFinishing || isDestroyed || id != activeAccountId) return@post
                if (reply.optBoolean("ok")) confirmWalletPayment(id, reply)
                else showWalletFeedback(Tone.WARN, "Remote transfer preparation failed", reply.optString("error"))
            }
        }.start()
    }

    private fun confirmWalletPayment(id: String, preview: JSONObject) {
        val metadata = (0 until walletAccounts.length()).map { walletAccounts.getJSONObject(it) }
            .firstOrNull { it.optString("id") == id } ?: return
        val sealed = runCatching {
            WalletKeyProtector.openAccount(this, id, metadata.optLong("created_at_unix"))
        }.getOrNull()
        val passInput = styledInput(if (sealed == null) "Wallet password" else "Leave blank to use the device vault", password = true)
        val sourceLine =
            "\nTotal debited: ${preview.optString("total_debited", preview.getString("amount"))} UPOW\nSource: ${preview.optString("source_node_id", "remote")} (remote outputs, not verified locally)\nBlock height: ${preview.optLong("tip_height")}"
        val message = "Recipient: ${preview.getString("recipient")}\n\n" +
            "Amount: ${preview.getString("amount")} UPOW\n" +
            "Change: ${preview.getString("change")} UPOW\n" +
            "Fee: ${preview.getString("fee")} UPOW\n" +
            "Burn: ${preview.optString("burn", "0.00000000")} UPOW$sourceLine"
        val dialog = AlertDialog.Builder(this)
            .setTitle("Sign on this device")
            .setMessage(message)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Sign and send") { _, _ ->
                val pass = passInput.text.toString().ifEmpty { sealed.orEmpty() }
                passInput.setText("")
                if (id != activeAccountId) return@setPositiveButton
                if (pass.isEmpty()) {
                    showWalletFeedback(Tone.WARN, "Wallet locked", "Enter your wallet password.")
                } else {
                    sendWalletPaymentRemote(id, preview, pass)
                }
            }
        dialog.setView(passInput)
        dialog.show()
    }

    private fun hexToBytes(hex: String): ByteArray {
        val clean = hex.trim()
        return ByteArray(clean.length / 2) { i ->
            clean.substring(i * 2, i * 2 + 2).toInt(16).toByte()
        }
    }

    private fun sendWalletPaymentRemote(id: String, preview: JSONObject, pass: String) {
        if (walletBusy) return
        val base = gatewayUrlInput.text.toString().trim().trimEnd('/')
        val submitTok = paymentSubmitTokenInput.text.toString().trim()
        if (!isAllowedTailscaleHttpsUrl(base)) {
            showWalletFeedback(Tone.WARN, "Submission rejected", "testnet HTTPS URL required.")
            return
        }
        walletBusy = true
        paymentPrepare.isEnabled = false
        Thread {
            val signed = runCatching {
                JSONObject(UpowNative.nativeSignPreparedTransfer(walletsDir().absolutePath, id, preview.toString(), pass))
            }.getOrElse { JSONObject().put("error", it.message ?: "Local signature failed.") }
            if (!signed.optBoolean("ok")) {
                handler.post {
                    walletBusy = false
                    paymentPrepare.isEnabled = true
                    if (!isFinishing && !isDestroyed) {
                        showWalletFeedback(Tone.NEG, "Signing failed", signed.optString("error"))
                    }
                }
                return@Thread
            }
            val txid = signed.getString("txid")
            val rawHex = signed.getString("raw_tx_hex")
            val rawBytes = hexToBytes(rawHex)
            // K14: Durably reserve inputs in TxJournalStore BEFORE broadcast!
            val planInputs = preview.optJSONObject("plan")?.optJSONArray("inputs")
            val reservedList = mutableListOf<String>()
            if (planInputs != null) {
                for (i in 0 until planInputs.length()) {
                    val pi = planInputs.optJSONObject(i) ?: continue
                    val pt = pi.optString("txid_hex", "")
                    val pv = pi.optInt("output_index", -1)
                    if (pt.length == 96 && pv >= 0) reservedList.add("$pt:$pv")
                }
            }
            val nowSec = System.currentTimeMillis() / 1000L
            TxJournalStore.record(
                this@MainActivity,
                TxJournalStore.JournalEntry(
                    chainId = expectedPilotChainId,
                    accountId = id,
                    txid = txid,
                    recipient = preview.optString("recipient", ""),
                    amountAtomic = preview.optString("amount_atomic", "0").toBigIntegerOrNull() ?: java.math.BigInteger.ZERO,
                    feeAtomic = preview.optString("fee_atomic", "0").toBigIntegerOrNull() ?: java.math.BigInteger.ZERO,
                    burnAtomic = preview.optString("burn_atomic", "0").toBigIntegerOrNull() ?: java.math.BigInteger.ZERO,
                    reservedOutpoints = reservedList,
                    status = "queued",
                    createdAtUnix = nowSec,
                    updatedAtUnix = nowSec,
                    confirmations = 0L,
                    blockHeight = null,
                    note = "signed_locally",
                ),
            )
            val submitResult = submitRawBytesToGateway(base, submitTok, rawBytes)
            handler.post {
                walletBusy = false
                paymentPrepare.isEnabled = true
                if (isFinishing || isDestroyed || id != activeAccountId) return@post
                lastRemoteSignedTxId = txid
                lastRemoteSignedRawHex = rawHex
                val code = submitResult.first
                if (code in 200..299) {
                    lastRemoteTxState = "mempool"
                    TxJournalStore.updateStatus(this@MainActivity, expectedPilotChainId, id, txid, "pending", note = "mempool_accepted")
                    retryRemoteTxBtn.visibility = View.GONE
                    paymentAmount.setText("")
                    val saved = pendingTransfers(id)
                    val next = JSONArray().put(txid)
                    for (i in 0 until minOf(saved.length(), 7)) {
                        val previous = saved.getString(i)
                        if (previous != txid) next.put(previous)
                    }
                    getSharedPreferences("wallet_transfer_ids", MODE_PRIVATE).edit().putString(id, next.toString()).apply()
                    showWalletFeedback(
                        Tone.GREEN,
                        "Node accepted · Mempool (0 confirmations)",
                        "Signed on this device and accepted by the node via the gateway.\nTxID: $txid",
                    )
                } else {
                    lastRemoteTxState = "node_reached"
                    TxJournalStore.updateStatus(
                        this@MainActivity,
                        expectedPilotChainId,
                        id,
                        txid,
                        if (code in 400..499) "dropped" else "unknown",
                        note = "http_$code",
                    )
                    retryRemoteTxBtn.visibility = View.VISIBLE
                    showWalletFeedback(
                        Tone.WARN,
                        "Submission failed (HTTP $code)",
                        "Check TxID status before retrying.\nTxID: $txid\nDetails: ${submitResult.second.take(140)}",
                    )
                }
                refreshWalletChain()
            }
        }.start()
    }

    private fun retryLastRemoteTx() {
        if (walletBusy || lastRemoteSignedRawHex.isEmpty() || lastRemoteSignedTxId.isEmpty()) return
        val base = gatewayUrlInput.text.toString().trim().trimEnd('/')
        val submitTok = paymentSubmitTokenInput.text.toString().trim()
        if (!isAllowedTailscaleHttpsUrl(base)) {
            showWalletFeedback(Tone.WARN, "Resubmission rejected", "testnet HTTPS URL required.")
            return
        }
        val retryAccount = activeAccountId
        val txid = lastRemoteSignedTxId
        val rawBytes = hexToBytes(lastRemoteSignedRawHex)
        walletBusy = true
        retryRemoteTxBtn.isEnabled = false
        Thread {
            val res = submitRawBytesToGateway(base, submitTok, rawBytes)
            handler.post {
                walletBusy = false
                retryRemoteTxBtn.isEnabled = true
                if (isFinishing || isDestroyed || retryAccount != activeAccountId || txid != lastRemoteSignedTxId) return@post
                if (res.first in 200..299) {
                    lastRemoteTxState = "mempool"
                    retryRemoteTxBtn.visibility = View.GONE
                    showWalletFeedback(Tone.GREEN, "Node accepted · Mempool (0 confirmations)", "Signed transaction resubmitted.\nTxID: $txid")
                } else {
                    showWalletFeedback(Tone.WARN, "Resubmission failed (HTTP ${res.first})", "Original TxID: $txid\n${res.second.take(140)}")
                }
                refreshWalletChain()
            }
        }.start()
    }

    private fun submitRawBytesToGateway(base: String, submitTok: String, rawBytes: ByteArray): Pair<Int, String> = runCatching {
        val conn = openGatewayConnection("$base/api/tx/submit-signed")
        conn.requestMethod = "POST"
        conn.connectTimeout = 6000
        conn.readTimeout = 8000
        conn.doOutput = true
        conn.setRequestProperty("Content-Type", "application/octet-stream")
        if (submitTok.isNotEmpty()) conn.setRequestProperty("Authorization", "Bearer $submitTok")
        conn.outputStream.use { it.write(rawBytes) }
        val code = conn.responseCode
        val resp = (if (code in 200..299) conn.inputStream else conn.errorStream)
            ?.readGatewayText().orEmpty()
        code to resp
    }.getOrElse { e -> 0 to (e.message ?: "network error") }

    private fun showBackupRecoveryDialog() {
        if (walletBusy) return
        if (activeAccountId.isEmpty()) {
            showWalletFeedback(Tone.WARN, "No account", "Create a wallet account first.")
            return
        }
        val id = activeAccountId
        val metadata = (0 until walletAccounts.length()).map { walletAccounts.getJSONObject(it) }
            .firstOrNull { it.optString("id") == id } ?: return
        val sealed = runCatching {
            WalletKeyProtector.openAccount(this, id, metadata.optLong("created_at_unix"))
        }.getOrNull()
        val wrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(8), dp(16), dp(4))
        }
        val curPassInput = styledInput(if (sealed == null) "Current account password" else "Current password (blank for device vault)", password = true)
        val bakPassInput = styledInput("New backup password (8+ characters)", password = true)
        wrap.addView(bodyText("Keep both the backup and password. Neither can be recovered if lost.", UiKit.WARN, 12f).apply { setPadding(0, 0, 0, dp(8)) })
        wrap.addView(curPassInput)
        wrap.addView(bakPassInput)
        AlertDialog.Builder(this)
            .setTitle("Encrypt wallet backup")
            .setView(wrap)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Create backup") { _, _ ->
                val curPass = curPassInput.text.toString().ifEmpty { sealed.orEmpty() }
                val bakPass = bakPassInput.text.toString()
                curPassInput.setText("")
                bakPassInput.setText("")
                if (curPass.isEmpty() || bakPass.length < 8) {
                    showWalletFeedback(Tone.WARN, "Invalid password", "Enter the current password and a backup password of at least 8 characters.")
                    return@setPositiveButton
                }
                Thread {
                    val reply = runCatching {
                        JSONObject(UpowNative.nativeExportWalletRecovery(walletsDir().absolutePath, id, curPass, bakPass))
                    }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "backup error") }
                    val savedPath = if (reply.optBoolean("ok")) {
                        runCatching {
                            val outDir = getExternalFilesDir("backups") ?: File(filesDir, "backups")
                            outDir.mkdirs()
                            val f = File.createTempFile("$id-", ".wallet.json", outDir)
                            f.writeText(reply.getString("keystore_json"))
                            f.absolutePath
                        }.getOrNull()
                    } else null
                    handler.post {
                        if (isFinishing || isDestroyed) return@post
                        if (!reply.optBoolean("ok")) {
                            showWalletFeedback(Tone.NEG, "Backup failed", reply.optString("error"))
                            return@post
                        }
                        val recCode = reply.getString("recovery_code")
                        val box = monoBox(recCode)
                        AlertDialog.Builder(this)
                            .setTitle("UPOW-REC-v1 backup ready")
                            .setMessage("File: ${savedPath ?: "text only"}\n\nWindows ↔ Android recovery code. Store securely and keep your backup password safe:")
                            .setView(box)
                            .setPositiveButton("Copy code") { _, _ ->
                                copyText("UPOW-REC-v1", recCode)
                                showWalletFeedback(Tone.GREEN, "Backup copied", "Recovery code copied. File: ${savedPath ?: "—"}")
                            }
                            .setNegativeButton("Close", null)
                            .show()
                    }
                }.start()
            }
            .show()
    }

    @Suppress("DEPRECATION")
    private fun chooseRecoveryFile() {
        try {
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
            }, RECOVERY_FILE_REQUEST)
        } catch (_: android.content.ActivityNotFoundException) {
            showWalletFeedback(Tone.WARN, "Could not open file picker", "Paste the encrypted file contents into the recovery field.")
        }
    }

    @Deprecated("Uses the Activity document picker")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != RECOVERY_FILE_REQUEST || resultCode != RESULT_OK) return
        val uri = data?.data ?: return
        Thread {
            val result = runCatching {
                contentResolver.openInputStream(uri)?.use { stream ->
                    val bytes = ByteArray(65_537)
                    var size = 0
                    while (size < bytes.size) {
                        val read = stream.read(bytes, size, bytes.size - size)
                        if (read <= 0) break
                        size += read
                    }
                    require(size in 1..65_536) { "Backup file is empty or exceeds 64 KiB." }
                    String(bytes, 0, size, Charsets.UTF_8).trimStart('\uFEFF').trim()
                } ?: error("Could not open file.")
            }
            handler.post {
                if (isFinishing || isDestroyed) return@post
                result.onSuccess { showImportRecoveryDialog(it) }
                    .onFailure { showWalletFeedback(Tone.WARN, "Could not read backup", it.message ?: "Could not read file.") }
            }
        }.start()
    }

    private fun showImportRecoveryDialog(prefilled: String = "") {
        if (walletBusy) return
        val wrap = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(8), dp(16), dp(4))
        }
        val codeInput = styledInput("Paste a UPOW-REC-v1:... code or .wallet.json", multiLine = true, monospace = true)
        codeInput.setText(prefilled)
        val recPassInput = styledInput("Backup / recovery password", password = true)
        val labelInput = styledInput("New account label (e.g. PC backup)")
        val localPassInput = styledInput("Device password (blank for Android Keystore)", password = true)
        wrap.addView(codeInput)
        wrap.addView(recPassInput)
        wrap.addView(labelInput)
        wrap.addView(localPassInput)
        AlertDialog.Builder(this)
            .setTitle("Import recovery key")
            .setView(ScrollView(this).apply { addView(wrap) })
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Verify and import") { _, _ ->
                val raw = codeInput.text.toString().trim()
                val recPass = recPassInput.text.toString()
                val lbl = labelInput.text.toString().trim()
                val manualLocal = localPassInput.text.toString()
                recPassInput.setText("")
                localPassInput.setText("")
                if (raw.isEmpty() || recPass.isEmpty()) {
                    showWalletFeedback(Tone.WARN, "Missing information", "Recovery data and backup password required.")
                    return@setPositiveButton
                }
                if (manualLocal.isNotEmpty() && manualLocal.length < 8) {
                    showWalletFeedback(Tone.WARN, "Invalid local password", "Use at least 8 characters for the local password.")
                    return@setPositiveButton
                }
                walletBusy = true
                Thread {
                    val tempTag = WalletKeyProtector.createPendingTag()
                    val localPass = if (manualLocal.isNotEmpty()) manualLocal else {
                        runCatching { WalletKeyProtector.generateAndSealPassphrase(this@MainActivity, tempTag) }
                            .getOrElse { "" }
                    }
                    val replyRaw = if (localPass.isEmpty()) {
                        JSONObject().put("ok", false).put("error", "Could not initialize device keystore.").toString()
                    } else {
                        runCatching {
                            UpowNative.nativeImportWalletRecovery(walletsDir().absolutePath, raw, recPass, lbl, localPass)
                        }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "import error").toString() }
                    }
                    val parsed = runCatching { JSONObject(replyRaw) }.getOrNull()
                    if (manualLocal.isEmpty()) {
                        if (parsed?.optBoolean("ok") == true) {
                            val cid = parsed.optJSONObject("created")?.optString("id", "").orEmpty()
                            if (cid.isNotEmpty()) runCatching { WalletKeyProtector.bindAccount(this@MainActivity, tempTag, cid) }
                        } else {
                            runCatching { WalletKeyProtector.discardPending(this@MainActivity, tempTag) }
                        }
                    }
                    handler.post {
                        walletBusy = false
                        if (isFinishing || isDestroyed) return@post
                        if (parsed?.optBoolean("ok") == true) {
                            applyWalletListJson(replyRaw, autoFillMining = true)
                            showWalletFeedback(Tone.GREEN, "Account restored", "Verified backup added. Existing accounts preserved.")
                        } else {
                            showWalletFeedback(Tone.NEG, "Import rejected", parsed?.optString("error") ?: replyRaw)
                        }
                    }
                }.start()
            }
            .show()
    }

    private fun buildWalletAccountRow(id: String, label: String, addr: String, isActive: Boolean): LinearLayout {
        val rowCard = card(
            fillHex = if (isActive) UiKit.ACCENT_SOFT else UiKit.SURFACE,
            strokeHex = if (isActive) "#634331" else UiKit.LINE,
        )
        val top = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        top.addView(
            cardTitle(label, if (isActive) UiKit.ACCENT_BRIGHT else UiKit.TEXT).apply {
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            },
        )
        top.addView(
            if (isActive) {
                pill("ACTIVE", UiKit.ACCENT, UiKit.ACCENT_INK)
            } else {
                pill("SAVED", UiKit.RAISED, UiKit.MUTED, UiKit.LINE)
            },
        )
        rowCard.addView(top)

        val preview = if (addr.length > 34) "${addr.take(20)}…${addr.takeLast(12)}" else addr
        rowCard.addView(
            TextView(this).apply {
                text = preview
                setTextColor(Color.parseColor(UiKit.MUTED))
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                typeface = Typeface.MONOSPACE
                setPadding(0, dp(6), 0, dp(10))
            },
        )

        val copyBtn = secondaryButton("Copy") {
            copyText(label, addr)
            Toast.makeText(this, "Address copied for $label.", Toast.LENGTH_SHORT).show()
        }
        val actBtn = if (isActive) {
            primaryButton("Use for mining") {
                payoutInput.setText(addr)
                selectTab(1)
            }
        } else {
            secondaryButton("Make active") {
                switchWalletAccountAsync(id)
            }
        }
        rowCard.addView(buttonRow(copyBtn, actBtn))
        return rowCard
    }

    private fun showWalletFeedback(tone: Tone, title: String, body: String) {
        val (bg, line, fg) = when (tone) {
            Tone.GREEN -> Triple(UiKit.GREEN_BG, UiKit.GREEN_LINE, UiKit.GREEN)
            Tone.WARN -> Triple(UiKit.WARN_BG, UiKit.WARN_LINE, UiKit.WARN)
            Tone.NEG -> Triple(UiKit.NEG_BG, UiKit.NEG_LINE, UiKit.NEG)
            else -> Triple(UiKit.INFO_BG, UiKit.INFO_LINE, UiKit.INFO)
        }
        walletFeedbackBanner.background = roundedBg(bg, line, 14, 1)
        walletFeedbackTitle.text = title
        walletFeedbackTitle.setTextColor(Color.parseColor(fg))
        walletFeedbackBody.text = body
        walletFeedbackBanner.visibility = View.VISIBLE
    }

    private fun copyText(label: String, value: String) {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
        cm.setPrimaryClip(ClipData.newPlainText(label, value))
    }

    // -------------------------------------------------------------------------
    // Mining Actions
    // -------------------------------------------------------------------------
    private fun startRemoteMiner() {
        if (!BuildConfig.MINING_ENABLED) {
            minerFeedback.text = "On-device mining is disabled in this distribution flavor."
            return
        }
        if (remoteMinerActive || remoteMinerThread?.isAlive == true) return
        if (!singleMinerCheck.isChecked) {
            minerFeedback.text = "Confirm only one miner is active before starting."
            minerFeedback.setTextColor(Color.parseColor(UiKit.WARN))
            return
        }
        val base = gatewayUrlInput.text.toString().trim().trimEnd('/')
        val workTok = minerWorkTokenInput.text.toString().trim()
        val addr = payoutInput.text.toString().trim().ifEmpty { activeWalletAddress }
        if (!isAllowedTailscaleHttpsUrl(base)) {
            minerFeedback.text = "Enter a testnet HTTPS URL to enable mining."
            minerFeedback.setTextColor(Color.parseColor(UiKit.WARN))
            return
        }
        if (!addr.startsWith("ut21")) {
            minerFeedback.text = "Enter a valid reward address (ut21...)."
            minerFeedback.setTextColor(Color.parseColor(UiKit.WARN))
            return
        }
        val duty = selectedDutyPct
        profileEditorWrap.visibility = View.GONE
        activeMinerSessionGen = UpowNative.nativeCurrentRemoteSessionGen()
        remoteMinerActive = true
        remoteMinerAttempts = 0L
        remoteMinerFound = 0L
        remoteMinerAccepted = 0L
        remoteMinerStale = 0L
        remoteMinerHps = 0.0
        remoteMinerStopReason = "—"
        remoteMinerStateText = "leasing"
        minerFeedback.text = "Connecting to work provider (one 128 MiB workspace, foreground)…"
        minerFeedback.setTextColor(Color.parseColor(UiKit.INFO))

        val sessionGen = activeMinerSessionGen
        remoteMinerThread = Thread {
            val startedMs = System.currentTimeMillis()
            while (remoteMinerActive) {
                val guardReason = checkRemoteMinerHardwareSafety()
                if (guardReason != null) {
                    stopRemoteMinerInternal(guardReason)
                    break
                }
                val liveDuty = selectedDutyPct.coerceIn(10, 85)
                val leaseRes = postJsonGateway("$base/api/work/lease", workTok, JSONObject().put("payout_address", addr).put("lease_secs", 30).put("nonce_span", 64).toString())
                if (leaseRes.first in listOf(401, 403, 404)) {
                    stopRemoteMinerInternal(if (leaseRes.first == 401) "provider_access_denied" else "work_provider_unavailable")
                    break
                }
                if (leaseRes.first !in 200..299) {
                    remoteMinerStateText = "waiting_job"
                    Thread.sleep(if (leaseRes.first == 429) 2500 else 1500)
                    continue
                }
                val job = runCatching { JSONObject(leaseRes.second) }.getOrNull()
                if (job == null || job.optString("payout_address") != addr ||
                    job.optString("chain_id_hex") != expectedPilotChainId ||
                    job.optString("genesis_id_hex") != expectedPilotGenesisId ||
                    job.optString("job_id").isEmpty()) {
                    stopRemoteMinerInternal("invalid_work_source")
                    break
                }
                // K08: lossless BigInteger decimal string nonces (never optLong/getLong!)
                val startBiOrNull = job.optString("nonce_start_str").ifEmpty { job.optString("nonce_start") }.toBigIntegerOrNull()
                val countBiOrNull = job.optString("nonce_count_str").ifEmpty { job.optString("nonce_count") }.toBigIntegerOrNull()
                if (startBiOrNull == null || countBiOrNull == null || countBiOrNull <= java.math.BigInteger.ZERO) {
                    stopRemoteMinerInternal("invalid_nonce_range")
                    break
                }
                val startBi: java.math.BigInteger = startBiOrNull
                val countBi: java.math.BigInteger = countBiOrNull
                var cursorBi: java.math.BigInteger = startBi
                val jobId = job.optString("job_id", "")
                val endNonceBi: java.math.BigInteger = startBi.add(countBi)
                remoteMinerStateText = "hashing_remote"
                while (remoteMinerActive && cursorBi < endNonceBi) {
                    val g2 = checkRemoteMinerHardwareSafety()
                    if (g2 != null) {
                        stopRemoteMinerInternal(g2)
                        break
                    }
                    job.put("cursor_nonce", cursorBi.toString())
                    val ev = runCatching {
                        JSONObject(UpowNative.nativeEvalRemoteWorkSliceWithGen(job.toString(), 2, liveDuty, sessionGen))
                    }.getOrNull()
                    if (ev == null || !ev.optBoolean("ok")) {
                        stopRemoteMinerInternal("pow_eval_error")
                        break
                    }
                    remoteMinerAttempts += ev.optLong("attempts", 0L)
                    val elapsedS = maxOf((System.currentTimeMillis() - startedMs) / 1000.0, 0.1)
                    remoteMinerHps = remoteMinerAttempts / elapsedS
                    if (ev.optBoolean("stopped") || ev.optBoolean("expired")) break
                    val nextBi = ev.optString("next_nonce_str").ifEmpty { ev.optString("next_nonce") }.toBigIntegerOrNull()
                    cursorBi = nextBi ?: cursorBi.add(java.math.BigInteger.ONE)
                    if (ev.optBoolean("found")) {
                        remoteMinerFound += 1
                        val candNonceStr = ev.optString("nonce_str").ifEmpty { ev.optString("nonce") }
                        if (candNonceStr.isEmpty()) {
                            stopRemoteMinerInternal("invalid_winning_nonce")
                            break
                        }
                        val sub = postJsonGateway(
                            "$base/api/work/submit",
                            workTok,
                            JSONObject().put("job_id", jobId).put("nonce_str", candNonceStr).put("nonce", candNonceStr).toString(),
                        )
                        if (sub.first == 401) {
                            stopRemoteMinerInternal("provider_access_denied")
                            break
                        }
                        val subJson = runCatching { JSONObject(sub.second) }.getOrNull()
                        when (subJson?.optString("status", "")) {
                            "committed", "already_committed" -> remoteMinerAccepted += 1
                            "stale", "stale_job" -> remoteMinerStale += 1
                        }
                        break
                    }
                    if (ev.optBoolean("exhausted")) break
                }
            }
            handler.post {
                if (!isFinishing && !isDestroyed) renderRemoteMinerSnapshot()
            }
        }.also { it.start() }
    }

    private fun checkRemoteMinerHardwareSafety(): String? {
        val pm = getSystemService(Context.POWER_SERVICE) as? android.os.PowerManager
        if (pm != null && !pm.isInteractive) return "screen_locked"
        val am = getSystemService(Context.ACTIVITY_SERVICE) as? android.app.ActivityManager
        val mi = android.app.ActivityManager.MemoryInfo()
        if (am != null) {
            am.getMemoryInfo(mi)
            if (mi.lowMemory) return "memory_pressure"
        }
        val bat = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        if (bat != null) {
            val level = bat.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = bat.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            if (level >= 0 && (level * 100 / scale) <= 20) return "battery_low"
            val tempTenths = bat.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0)
            if (tempTenths >= 420) return "thermal_limit"
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && pm != null) {
            if (pm.currentThermalStatus >= android.os.PowerManager.THERMAL_STATUS_SEVERE) return "thermal_status_severe"
        }
        return null
    }

    private fun stopRemoteMinerInternal(reason: String) {
        remoteMinerActive = false
        remoteMinerStopReason = reason
        remoteMinerStateText = "stopped"
        Thread { runCatching { UpowNative.nativeStopRemoteMiner() } }.start()
    }

    private fun stopRemoteMiner(reason: String) {
        stopRemoteMinerInternal(reason)
        minerFeedback.text = "Remote worker stopped ($reason)"
        minerFeedback.setTextColor(Color.parseColor(UiKit.MUTED))
        renderRemoteMinerSnapshot()
    }

    private fun renderRemoteMinerSnapshot() {
        minerStateMetric.text = remoteMinerStateText
        minerHpsMetric.text = "${"%.2f".format(java.util.Locale.US, remoteMinerHps)} H/s"
        minerAttemptsMetric.text = "$remoteMinerAttempts"
        minerBlocksMetric.text = "$remoteMinerFound / $remoteMinerAccepted"
        minerStaleMetric.text = "$remoteMinerStale"
        minerStopVal.text = remoteMinerStopReason
    }

    private fun postJsonGateway(urlStr: String, bearer: String, jsonBody: String): Pair<Int, String> = runCatching {
        val conn = openGatewayConnection(urlStr)
        conn.requestMethod = "POST"
        conn.connectTimeout = 5000
        conn.readTimeout = 8000
        conn.doOutput = true
        conn.setRequestProperty("Content-Type", "application/json")
        if (bearer.isNotEmpty()) conn.setRequestProperty("Authorization", "Bearer $bearer")
        conn.outputStream.use { it.write(jsonBody.toByteArray(Charsets.UTF_8)) }
        val code = conn.responseCode
        val resp = (if (code in 200..299) conn.inputStream else conn.errorStream)
            ?.readGatewayText().orEmpty()
        code to resp
    }.getOrElse { e -> 0 to (e.message ?: "network error") }

}
