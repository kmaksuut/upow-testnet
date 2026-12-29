package local.upow.testnet1

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.text.InputType
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView

/**
 * Warm-dark U-PoW design system tokens and pure-Android UI builders (zero AndroidX dependency).
 * Palette matches the U-PoW desktop app (`apps/desktop/src/app.css`).
 */
object UiKit {
    const val CANVAS = "#0E1013"
    const val BAR = "#0B0D10"
    const val SURFACE = "#14171C"
    const val RAISED = "#1B1F26"
    const val LINE = "#262B34"
    const val LINE_STRONG = "#353C49"
    const val TEXT = "#F2F1ED"
    const val MUTED = "#9AA1AC"
    const val SUBTLE = "#7D8592"
    const val ACCENT = "#FFB38B"
    const val ACCENT_BRIGHT = "#FFC9AA"
    const val ACCENT_INK = "#27150D"
    const val ACCENT_SOFT = "#2B1D16"
    const val GREEN = "#55C48C"
    const val GREEN_BG = "#14241C"
    const val GREEN_LINE = "#244736"
    const val WARN = "#E9B95A"
    const val WARN_BG = "#251F12"
    const val WARN_LINE = "#4A3C1E"
    const val NEG = "#E37368"
    const val NEG_BG = "#2A1817"
    const val NEG_LINE = "#542B28"
    const val INFO = "#7DD3FC"
    const val INFO_BG = "#18252E"
    const val INFO_LINE = "#2C4859"

    enum class Tone { ACCENT, GREEN, WARN, NEG, INFO, NEUTRAL }

    fun Context.dp(value: Int): Int =
        TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value.toFloat(),
            resources.displayMetrics,
        ).toInt()

    fun Context.roundedBg(
        fillHex: String,
        strokeHex: String? = null,
        radiusDp: Int = 14,
        strokeDp: Int = 1,
    ): GradientDrawable = GradientDrawable().apply {
        shape = GradientDrawable.RECTANGLE
        cornerRadius = dp(radiusDp).toFloat()
        setColor(Color.parseColor(fillHex))
        if (strokeHex != null) {
            setStroke(dp(strokeDp).coerceAtLeast(1), Color.parseColor(strokeHex))
        }
    }

    fun Context.rippleBg(
        fillHex: String,
        strokeHex: String? = null,
        radiusDp: Int = 12,
        rippleHex: String = "#33FFFFFF",
    ): RippleDrawable {
        val content = roundedBg(fillHex, strokeHex, radiusDp, 1)
        val mask = roundedBg("#FFFFFF", null, radiusDp, 0)
        return RippleDrawable(ColorStateList.valueOf(Color.parseColor(rippleHex)), content, mask)
    }

    fun Context.card(fillHex: String = SURFACE, strokeHex: String = LINE): LinearLayout =
        LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg(fillHex, strokeHex, 16, 1)
            setPadding(dp(16), dp(15), dp(16), dp(15))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply {
                bottomMargin = dp(12)
            }
        }

    fun Context.sectionLabel(text: String): TextView = TextView(this).apply {
        this.text = text.uppercase()
        setTextColor(Color.parseColor(MUTED))
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
        letterSpacing = 0.08f
        setPadding(dp(2), dp(2), 0, dp(8))
    }

    fun Context.cardTitle(text: String, colorHex: String = TEXT): TextView = TextView(this).apply {
        this.text = text
        setTextColor(Color.parseColor(colorHex))
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
    }

    fun Context.bodyText(text: String, colorHex: String = MUTED, sizeSp: Float = 13f): TextView =
        TextView(this).apply {
            this.text = text
            setTextColor(Color.parseColor(colorHex))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, sizeSp)
            setLineSpacing(dp(2).toFloat(), 1.1f)
        }

    fun Context.pill(text: String, bgHex: String, fgHex: String, strokeHex: String? = null): TextView =
        TextView(this).apply {
            this.text = text
            setTextColor(Color.parseColor(fgHex))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            background = roundedBg(bgHex, strokeHex, 999, 1)
            setPadding(dp(10), dp(4), dp(10), dp(4))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }

    fun Context.banner(tone: Tone, title: String, body: String): LinearLayout {
        val (bg, line, fg) = when (tone) {
            Tone.GREEN -> Triple(GREEN_BG, GREEN_LINE, GREEN)
            Tone.WARN -> Triple(WARN_BG, WARN_LINE, WARN)
            Tone.NEG -> Triple(NEG_BG, NEG_LINE, NEG)
            Tone.INFO -> Triple(INFO_BG, INFO_LINE, INFO)
            Tone.ACCENT -> Triple(ACCENT_SOFT, "#5E4036", ACCENT)
            Tone.NEUTRAL -> Triple(RAISED, LINE, MUTED)
        }
        return LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg(bg, line, 14, 1)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply {
                bottomMargin = dp(12)
            }
            addView(
                TextView(this@banner).apply {
                    text = title
                    setTextColor(Color.parseColor(fg))
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
                    typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                },
            )
            addView(
                TextView(this@banner).apply {
                    text = body
                    setTextColor(Color.parseColor(TEXT))
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                    setPadding(0, dp(4), 0, 0)
                    setLineSpacing(dp(1).toFloat(), 1.12f)
                },
            )
        }
    }

    fun Context.metricTile(label: String, valueView: TextView): LinearLayout =
        LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg(RAISED, LINE, 13, 1)
            setPadding(dp(13), dp(11), dp(13), dp(11))
            addView(
                TextView(this@metricTile).apply {
                    text = label
                    setTextColor(Color.parseColor(SUBTLE))
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
                    typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
                    maxLines = 2
                    ellipsize = TextUtils.TruncateAt.END
                },
            )
            valueView.apply {
                setTextColor(Color.parseColor(TEXT))
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
                typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                setPadding(0, dp(3), 0, 0)
                maxLines = 2
                ellipsize = TextUtils.TruncateAt.END
            }
            addView(valueView)
        }

    fun Context.kvRow(key: String, valueView: TextView): LinearLayout =
        LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(5), 0, dp(5))
            addView(
                TextView(this@kvRow).apply {
                    text = key
                    setTextColor(Color.parseColor(SUBTLE))
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                    layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 0.42f)
                },
            )
            valueView.apply {
                setTextColor(Color.parseColor(TEXT))
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                typeface = Typeface.MONOSPACE
                gravity = Gravity.END
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 0.58f)
            }
            addView(valueView)
        }

    fun Context.primaryButton(label: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            isAllCaps = false
            setTextColor(Color.parseColor(ACCENT_INK))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f)
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            background = rippleBg(ACCENT, null, 12, "#40392018")
            stateListAnimator = null
            minHeight = dp(48)
            minimumHeight = dp(48)
            setPadding(dp(16), dp(12), dp(16), dp(12))
            setOnClickListener { onClick() }
        }

    fun Context.secondaryButton(label: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            isAllCaps = false
            setTextColor(Color.parseColor(TEXT))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            background = rippleBg(RAISED, LINE_STRONG, 12, "#33FFB38B")
            stateListAnimator = null
            minHeight = dp(48)
            minimumHeight = dp(48)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            setOnClickListener { onClick() }
        }

    fun Context.dangerButton(label: String, onClick: () -> Unit): Button =
        Button(this).apply {
            text = label
            isAllCaps = false
            setTextColor(Color.parseColor(NEG))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            background = rippleBg(NEG_BG, NEG_LINE, 12, "#33E899BF")
            stateListAnimator = null
            minHeight = dp(48)
            minimumHeight = dp(48)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            setOnClickListener { onClick() }
        }

    fun Context.styledInput(
        hintText: String,
        multiLine: Boolean = false,
        password: Boolean = false,
        monospace: Boolean = false,
    ): EditText = EditText(this).apply {
        hint = hintText
        setHintTextColor(Color.parseColor(SUBTLE))
        setTextColor(Color.parseColor(TEXT))
        setTextSize(TypedValue.COMPLEX_UNIT_SP, if (monospace) 12.5f else 13.5f)
        if (monospace) typeface = Typeface.MONOSPACE
        background = roundedBg(RAISED, LINE_STRONG, 12, 1)
        setPadding(dp(13), dp(11), dp(13), dp(11))
        minHeight = dp(48)
        layoutParams = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
        ).apply {
            bottomMargin = dp(10)
        }
        when {
            multiLine -> {
                inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                minLines = 5
                maxLines = 9
                gravity = Gravity.TOP or Gravity.START
            }
            password -> {
                inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
                isSingleLine = true
            }
            else -> {
                inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                isSingleLine = true
            }
        }
    }

    fun Context.monoBox(text: String): TextView = TextView(this).apply {
        this.text = text
        setTextColor(Color.parseColor(TEXT))
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
        typeface = Typeface.MONOSPACE
        background = roundedBg(RAISED, LINE, 12, 1)
        setPadding(dp(12), dp(11), dp(12), dp(11))
        setTextIsSelectable(true)
        setLineSpacing(dp(2).toFloat(), 1.15f)
    }

    fun Context.divider(): View = View(this).apply {
        setBackgroundColor(Color.parseColor(LINE))
        layoutParams = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            dp(1).coerceAtLeast(1),
        ).apply {
            topMargin = dp(8)
            bottomMargin = dp(8)
        }
    }

    fun Context.buttonRow(
        left: View,
        right: View,
        leftWeight: Float = 1f,
        rightWeight: Float = 1f,
        gapDp: Int = 8,
    ): LinearLayout = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        layoutParams = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
        )
        addView(
            left,
            LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, leftWeight).apply {
                marginEnd = dp(gapDp / 2)
            },
        )
        addView(
            right,
            LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, rightWeight).apply {
                marginStart = dp(gapDp / 2)
            },
        )
    }
}
