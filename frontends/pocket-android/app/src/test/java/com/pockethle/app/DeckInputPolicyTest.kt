package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class DeckInputPolicyTest {
    private fun defaults() =
        JSONObject(
            javaClass.getResourceAsStream("/deck-input-defaults.json")!!.bufferedReader().readText()
        )

    // Android's org.json API has no similar(); compare these string-only fixtures
    // structurally without depending on object-key order or a desktop JSON extension.
    private fun stringMap(value: JSONObject): Map<String, String> =
        value.keys().asSequence().associateWith { value.getString(it) }

    private fun stringList(value: org.json.JSONArray): List<String> =
        (0 until value.length()).map { value.getString(it) }

    @Test
    fun androidHasNoScreenshotOrRecordingShortcuts() {
        for (giz in listOf(false, true)) {
            assertNull(DeckInputPolicy.tap("Mode"))
            assertNull(DeckInputPolicy.hold("Mode", giz))
            assertEquals(DeckInputPolicy.Action.SESSION_MENU, DeckInputPolicy.hold("Start", giz))
            assertFalse(DeckInputPolicy.reserved("Mode", giz))
            assertFalse(DeckInputPolicy.reserved("Misc1", giz))
            val tracker = DeckHostTracker()
            assertFalse(tracker.down(1, "Mode", 0, giz))
            assertTrue(tracker.down(1, "Start", 0, giz))
            assertEquals(listOf(DeckInputPolicy.Action.SESSION_MENU), tracker.due(1000, giz))
            assertNull(tracker.up(1, "Start", 1001, giz))
            assertEquals(
                DeckInputPolicy.ROTATION_COMMAND,
                InputBindings(LauncherConfig.default(), giz).controllerKey("Misc1"),
            )
        }
        for (key in listOf("F10", "F11")) {
            assertTrue(DeckInputPolicy.reservedKey(key))
            assertNull(DeckInputPolicy.key(key))
        }
    }

    @Test
    fun factoryMapsAndProfileOverridesMatchSharedDeckReference() {
        val reference = defaults()
        val expected = reference.getJSONObject("controller")
        assertEquals(stringMap(expected), stringMap(InputBindings.defaultController()))
        val codes = reference.getJSONObject("vk_codes")
        codes.keys().forEach { name ->
            assertEquals(codes.getInt(name), InputBindings.buttons[name]!!.second)
        }
        assertEquals("1", InputBindings.namedKey(android.view.KeyEvent.KEYCODE_1))
        assertEquals("2", InputBindings.namedKey(android.view.KeyEvent.KEYCODE_2))
        assertEquals("F12", InputBindings.namedKey(android.view.KeyEvent.KEYCODE_F12))
        val actualKeys = InputBindings.defaultKeyboard()
        val keys = reference.getJSONArray("keyboard")
        for (i in 0 until keys.length()) {
            val entry = keys.getJSONObject(i)
            val other =
                (0 until actualKeys.length())
                    .map { actualKeys.getJSONObject(it) }
                    .single { it.getString("button") == entry.getString("button") }
            assertEquals(
                stringList(entry.getJSONArray("keys")),
                stringList(other.getJSONArray("keys")),
            )
        }
        for ((gizmondo, field) in listOf(false to "ppc_overrides", true to "gizmondo_overrides")) {
            val overrides = reference.getJSONObject(field)
            overrides.keys().forEach { name ->
                assertEquals(overrides.getString(name), DeckInputPolicy.guest(name, gizmondo))
            }
            val config =
                LauncherConfig.default()
                    .copy(originalJson = JSONObject().put("gamepad_bindings", expected).toString())
            val bindings = InputBindings(config, gizmondo)
            overrides.keys().forEach { name ->
                assertEquals(
                    InputBindings.buttons[overrides.getString(name)]!!.second,
                    bindings.controllerKey(name),
                )
            }
            val controls =
                org.json.JSONArray(
                    javaClass
                        .getResourceAsStream("/controller-layout.json")!!
                        .bufferedReader()
                        .readText()
                )
            for (i in 0 until controls.length()) {
                val name = controls.getJSONObject(i).getString("input")
                val host = name in listOf("Select", "Start")
                val button = overrides.optString(name).ifEmpty { expected.optString(name) }
                assertEquals(
                    "$name / gizmondo=$gizmondo",
                    if (host) null else InputBindings.buttons[button]?.second,
                    bindings.controllerKey(name),
                )
            }
        }
    }

    @Test
    fun gizmondoHidesTurboAndIgnoresLegacyTurboKeys() {
        val state = InputEditorState("{}")
        assertFalse(state.visibleButtons(true).contains("turbo"))
        assertTrue(state.visibleButtons(false).contains("turbo"))
        state.assign("T", false, "turbo")
        assertNull(state.assignment("T", false, true))
        assertEquals("turbo", state.assignment("T", false, false))
        assertFalse(state.assigned("giz_piano3", true, true, listOf("Select")))
        assertEquals(DeckInputPolicy.Action.EXIT, DeckInputPolicy.hold("Select", true))
        state.reset(true, defaults())
        assertEquals(stringMap(defaults().getJSONObject("controller")), stringMap(state.controller))
    }

    @Test
    fun sessionMenuAndFilterAreMutuallyExclusiveAtTheHoldBoundary() {
        for (giz in listOf(false, true)) {
            val tracker = DeckHostTracker()
            for (elapsed in listOf(649L, 650L)) {
                tracker.down(1, "Start", 0, giz)
                val expected = if (elapsed < 650) DeckInputPolicy.Action.NEXT_FILTER else DeckInputPolicy.Action.SESSION_MENU
                assertEquals(expected, tracker.up(1, "Start", elapsed, giz))
                assertTrue(tracker.due(700, giz).isEmpty())
            }
        }
    }

    @Test
    fun longPressNeverAlsoExecutesTapAndPauseCancelsPendingActions() {
        val held = DeckHostTracker()
        assertTrue(held.down(1, "Back", 0, true))
        assertTrue(held.due(649, true).isEmpty())
        assertEquals(listOf(DeckInputPolicy.Action.EXIT), held.due(650, true))
        assertNull(held.up(1, "Select", 800, true))
        held.down(2, "Select", 1000, false)
        assertEquals(DeckInputPolicy.Action.FULLSCREEN, held.up(2, "Back", 1200, false))
        held.down(1, "Start", 2000, false)
        held.clear()
        assertTrue(held.due(3000, false).isEmpty())
        assertNull(held.up(1, "Start", 3000, false))
    }
}
