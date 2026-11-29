package dev.lorendb.filamentmail

import android.content.Context
import android.text.InputType
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection

class FilamentSurfaceView(context: Context) : SurfaceView(context), SurfaceHolder.Callback {

    init {
        isFocusable = true
        isFocusableInTouchMode = true
        holder.addCallback(this)
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        val frame = holder.surfaceFrame
        val w = frame.width().coerceAtLeast(1)
        val h = frame.height().coerceAtLeast(1)
        val density = resources.displayMetrics.density
        NativeBridge.nativeSurfaceCreated(holder.surface, w, h, density)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        val density = resources.displayMetrics.density
        NativeBridge.nativeSurfaceChanged(width.coerceAtLeast(1), height.coerceAtLeast(1), density)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        NativeBridge.nativeSurfaceDestroyed()
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val actionMasked = event.actionMasked
        val actionIndex = event.actionIndex
        when (actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                val id = event.getPointerId(0)
                NativeBridge.nativeTouch(ACTION_DOWN, id, event.getX(0), event.getY(0), event.eventTime)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val id = event.getPointerId(actionIndex)
                NativeBridge.nativeTouch(
                    ACTION_UP,
                    id,
                    event.getX(actionIndex),
                    event.getY(actionIndex),
                    event.eventTime,
                )
            }
            MotionEvent.ACTION_MOVE -> {
                if (event.pointerCount > 0) {
                    val id = event.getPointerId(0)
                    for (h in 0 until event.historySize) {
                        NativeBridge.nativeTouch(
                            ACTION_MOVE,
                            id,
                            event.getHistoricalX(0, h),
                            event.getHistoricalY(0, h),
                            event.getHistoricalEventTime(h),
                        )
                    }
                    NativeBridge.nativeTouch(ACTION_MOVE, id, event.getX(0), event.getY(0), event.eventTime)
                }
            }
            MotionEvent.ACTION_CANCEL -> {
                val id = if (event.pointerCount > 0) event.getPointerId(0) else 0
                NativeBridge.nativeTouch(ACTION_CANCEL, id, event.x, event.y, event.eventTime)
            }
            else -> return super.onTouchEvent(event)
        }
        return true
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or
            InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_ACTION_NONE
        return FilamentInputConnection(this)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (dispatchAndroidKey(event)) return true
        return super.onKeyDown(keyCode, event)
    }

    private fun dispatchAndroidKey(event: KeyEvent): Boolean {
        if (event.action != KeyEvent.ACTION_DOWN && event.action != KeyEvent.ACTION_MULTIPLE) {
            return false
        }
        if (event.keyCode == KeyEvent.KEYCODE_BACK) {
            return false
        }

        val shift = event.isShiftPressed
        val ctrl = event.isCtrlPressed
        val alt = event.isAltPressed

        val named = when (event.keyCode) {
            KeyEvent.KEYCODE_DEL -> "backspace"
            KeyEvent.KEYCODE_FORWARD_DEL -> "delete"
            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> "enter"
            KeyEvent.KEYCODE_TAB -> "tab"
            KeyEvent.KEYCODE_ESCAPE -> "escape"
            KeyEvent.KEYCODE_DPAD_UP -> "up"
            KeyEvent.KEYCODE_DPAD_DOWN -> "down"
            KeyEvent.KEYCODE_DPAD_LEFT -> "left"
            KeyEvent.KEYCODE_DPAD_RIGHT -> "right"
            KeyEvent.KEYCODE_MOVE_HOME -> "home"
            KeyEvent.KEYCODE_MOVE_END -> "end"
            KeyEvent.KEYCODE_PAGE_UP -> "pageup"
            KeyEvent.KEYCODE_PAGE_DOWN -> "pagedown"
            else -> null
        }

        if (named != null) {
            NativeBridge.nativeKeyEvent(named, null, shift, ctrl, alt)
            return true
        }

        val unicode = event.unicodeChar
        if (unicode != 0 && !Character.isISOControl(unicode)) {
            val ch = String(Character.toChars(unicode))
            NativeBridge.nativeKeyEvent(ch.lowercase(), if (ctrl || alt) null else ch, shift, ctrl, alt)
            return true
        }

        if (ctrl) {
            val baseChar = event.getUnicodeChar(0)
            if (baseChar != 0 && !Character.isISOControl(baseChar)) {
                val k = String(Character.toChars(baseChar)).lowercase()
                NativeBridge.nativeKeyEvent(k, null, shift, true, alt)
                return true
            }
        }
        return false
    }

    private inner class FilamentInputConnection(targetView: FilamentSurfaceView) :
        BaseInputConnection(targetView, false) {

        override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
            val str = text?.toString()
            if (!str.isNullOrEmpty()) {
                NativeBridge.nativeTextInput(str)
            }
            return true
        }

        override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
            // Treat composing commits cleanly by committing on finish or forwarding when non-empty.
            return super.setComposingText(text, newCursorPosition)
        }

        override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
            repeat(beforeLength.coerceIn(0, 64)) {
                NativeBridge.nativeKeyEvent("backspace", null, false, false, false)
            }
            repeat(afterLength.coerceIn(0, 64)) {
                NativeBridge.nativeKeyEvent("delete", null, false, false, false)
            }
            return true
        }

        override fun sendKeyEvent(event: KeyEvent): Boolean {
            if (event.action == KeyEvent.ACTION_DOWN) {
                if (dispatchAndroidKey(event)) return true
            }
            return super.sendKeyEvent(event)
        }

        override fun performEditorAction(editorAction: Int): Boolean {
            NativeBridge.nativeKeyEvent("enter", null, false, false, false)
            return true
        }
    }

    companion object {
        private const val ACTION_DOWN = 0
        private const val ACTION_UP = 1
        private const val ACTION_MOVE = 2
        private const val ACTION_CANCEL = 3
    }
}
