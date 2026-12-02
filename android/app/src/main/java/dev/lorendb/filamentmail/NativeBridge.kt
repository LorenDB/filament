package dev.lorendb.filamentmail

import android.view.Surface

object NativeBridge {
    init {
        System.loadLibrary("filament_mail")
    }

    external fun nativeInit(activity: MainActivity, demoMode: Boolean, darkMode: Boolean)
    external fun nativeSurfaceCreated(surface: Surface, width: Int, height: Int, density: Float)
    external fun nativeSurfaceChanged(width: Int, height: Int, density: Float)
    external fun nativeSurfaceDestroyed()
    external fun nativeTouch(action: Int, pointerId: Int, x: Float, y: Float, eventTimeMs: Long)
    external fun nativeTextInput(text: String)
    external fun nativeKeyEvent(
        key: String,
        keyChar: String?,
        shift: Boolean,
        ctrl: Boolean,
        alt: Boolean,
    )
    external fun nativeBackPressed()
    external fun nativeInsetsChanged(
        topDp: Float,
        bottomDp: Float,
        leftDp: Float,
        rightDp: Float,
        imeBottomDp: Float,
    )
    external fun nativeAppearanceChanged(dark: Boolean)
    external fun nativeAppLifecycle(resumed: Boolean)
    external fun nativeVsync()
    external fun nativeFilesPicked(paths: Array<String>?)
}
