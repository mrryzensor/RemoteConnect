package __PACKAGE_NAME__

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Context
import android.graphics.Path
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import org.json.JSONObject
import kotlin.math.hypot

class RemoteControlAccessibilityService : AccessibilityService() {
  companion object {
    @Volatile
    var instance: RemoteControlAccessibilityService? = null

    /** Automatically disables this Accessibility Service (API 24+) when remote session ends
     *  so banking and security-sensitive apps never see an idle Accessibility Service running. */
    fun disableIfRunning(): Boolean {
      val svc = instance ?: return false
      return try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
          svc.disableSelf()
          instance = null
          true
        } else {
          false
        }
      } catch (_: Exception) {
        false
      }
    }
  }

  private var isLeftDown = false
  private var downX = 0f
  private var downY = 0f
  private var downMs = 0L
  private var lastX = 0f
  private var lastY = 0f

  override fun onServiceConnected() {
    super.onServiceConnected()
    instance = this
  }

  override fun onAccessibilityEvent(event: AccessibilityEvent?) {
    // No-op: service is used strictly for remote gesture & text input injection
  }

  override fun onInterrupt() {
    // No-op
  }

  override fun onDestroy() {
    if (instance === this) {
      instance = null
    }
    super.onDestroy()
  }

  /** Full physical screen size (including status & navigation bars) matching MediaProjection. */
  private fun getRealScreenSize(): Pair<Float, Float> {
    val wm = getSystemService(Context.WINDOW_SERVICE) as WindowManager
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      val bounds = wm.maximumWindowMetrics.bounds
      Pair(bounds.width().toFloat().coerceAtLeast(1f), bounds.height().toFloat().coerceAtLeast(1f))
    } else {
      val dm = DisplayMetrics()
      @Suppress("DEPRECATION")
      wm.defaultDisplay.getRealMetrics(dm)
      Pair(dm.widthPixels.toFloat().coerceAtLeast(1f), dm.heightPixels.toFloat().coerceAtLeast(1f))
    }
  }

  fun handleRemoteCommand(json: JSONObject) {
    val cmd = json.optString("cmd")
    val (screenW, screenH) = getRealScreenSize()

    when (cmd) {
      "mouse_move" -> {
        val nx = json.optDouble("x", 0.5).toFloat().coerceIn(0f, 1f)
        val ny = json.optDouble("y", 0.5).toFloat().coerceIn(0f, 1f)
        lastX = nx * screenW
        lastY = ny * screenH
      }
      "mouse_button" -> {
        val btn = json.optString("button", "left")
        val pressed = json.optBoolean("pressed", false)
        val nx = json.optDouble("x", 0.5).toFloat().coerceIn(0f, 1f)
        val ny = json.optDouble("y", 0.5).toFloat().coerceIn(0f, 1f)
        val px = nx * screenW
        val py = ny * screenH

        if (btn == "right") {
          if (!pressed) {
            performGlobalAction(GLOBAL_ACTION_BACK)
          }
          return
        }
        if (btn == "middle") {
          if (!pressed) {
            performGlobalAction(GLOBAL_ACTION_HOME)
          }
          return
        }

        if (pressed) {
          isLeftDown = true
          downX = px
          downY = py
          downMs = SystemClock.uptimeMillis()
          lastX = px
          lastY = py
        } else if (isLeftDown) {
          isLeftDown = false
          val dist = hypot((px - downX).toDouble(), (py - downY).toDouble())
          val heldMs = (SystemClock.uptimeMillis() - downMs).coerceIn(40L, 1200L)
          if (dist < 18.0) {
            // Short click -> crisp 45ms tap; long hold (>= 420ms) -> long press!
            performTap(px, py, if (heldMs >= 420L) heldMs else 45L)
          } else {
            performSwipe(downX, downY, px, py, heldMs.coerceIn(140L, 450L))
          }
        }
      }
      "mouse_scroll" -> {
        val dy = json.optInt("dy", 0)
        if (dy != 0) {
          val cx = if (lastX > 1f) lastX else screenW * 0.5f
          val cy = if (lastY > 1f) lastY else screenH * 0.5f
          val delta = if (dy > 0) -screenH * 0.24f else screenH * 0.24f
          val toY = (cy + delta).coerceIn(40f, screenH - 40f)
          performSwipe(cx, cy, cx, toY, 180L)
        }
      }
      "key_event" -> {
        val pressed = json.optBoolean("pressed", false)
        if (!pressed) return
        val code = json.optString("code", "")
        val key = json.optString("key", "")
        when {
          code == "Escape" || key == "Escape" || code == "BrowserBack" -> {
            performGlobalAction(GLOBAL_ACTION_BACK)
          }
          code == "Home" || code == "MetaLeft" || key == "Meta" -> {
            performGlobalAction(GLOBAL_ACTION_HOME)
          }
          code == "Tab" && key == "Recents" -> {
            performGlobalAction(GLOBAL_ACTION_RECENTS)
          }
          code == "Backspace" || key == "Backspace" -> {
            editFocusedText(isBackspace = true, appendText = null)
          }
          code == "Enter" || key == "Enter" || code == "NumpadEnter" -> {
            performFocusedEnter()
          }
          code == "Space" || key == " " -> {
            editFocusedText(isBackspace = false, appendText = " ")
          }
          key.length == 1 && !key[0].isISOControl() -> {
            editFocusedText(isBackspace = false, appendText = key)
          }
        }
      }
    }
  }

  private fun editFocusedText(isBackspace: Boolean, appendText: String?) {
    try {
      val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
      val rawText = focused.text?.toString() ?: ""
      val hintText = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        focused.hintText?.toString()
      } else {
        null
      }
      // WhatsApp / Telegram / custom EditTexts often expose the placeholder ("Mensaje")
      // in `focused.text` even when `isShowingHintText` is false!
      val isPlaceholder = focused.isShowingHintText
        || (!hintText.isNullOrEmpty() && rawText == hintText)
        || (focused.textSelectionStart == 0 && focused.textSelectionEnd == 0 && !hintText.isNullOrEmpty() && rawText.equals(hintText, ignoreCase = true))
      val existing = if (isPlaceholder) "" else rawText
      val next = when {
        isBackspace -> if (existing.isNotEmpty()) existing.dropLast(1) else ""
        appendText != null -> existing + appendText
        else -> existing
      }
      val args = Bundle().apply {
        putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, next)
      }
      focused.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
    } catch (_: Exception) {
      // ignore if focused node is not editable
    }
  }

  private fun performFocusedEnter() {
    try {
      val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        focused.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
      } else {
        editFocusedText(isBackspace = false, appendText = "\n")
      }
    } catch (_: Exception) {
      // ignore
    }
  }

  private fun performTap(x: Float, y: Float, durationMs: Long = 45L) {
    val path = Path().apply { moveTo(x, y) }
    val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
    dispatchGesture(GestureDescription.Builder().addStroke(stroke).build(), null, null)
  }

  private fun performSwipe(x0: Float, y0: Float, x1: Float, y1: Float, durationMs: Long) {
    val path = Path().apply {
      moveTo(x0, y0)
      lineTo(x1, y1)
    }
    val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
    dispatchGesture(GestureDescription.Builder().addStroke(stroke).build(), null, null)
  }
}
