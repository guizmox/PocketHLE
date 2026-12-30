package com.pockethle.app

internal enum class LibraryTab(val label: String) {
    Gizmondo("Gizmondo"),
    PocketPc("PocketPC/WinMobile"),
    WindowsCe("WinCE Images");

    companion object {
        fun selected(gizmondo: Boolean, ce: Boolean) = when {
            ce -> WindowsCe
            gizmondo -> Gizmondo
            else -> PocketPc
        }
    }
}

internal val informationSections = listOf(
    "identity" to "IDENTITY",
    "executable" to "EXECUTABLE",
    "dependencies" to "DEPENDENCIES",
    "graphics" to "DISPLAY & GRAPHICS",
    "hardware" to "HARDWARE",
    "game_data" to "GAME DATA",
    "languages" to "LANGUAGES"
)
