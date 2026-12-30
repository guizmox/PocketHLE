package com.pockethle.app

import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element

class FrontendChoicesTest {
    private fun resource(name: String) = requireNotNull(javaClass.getResourceAsStream("/$name"))

    @Test fun renderedChoicesMatchReference() {
        val expected = resource("frontend-parity.tsv").bufferedReader().useLines { lines ->
            lines.filterNot { it.startsWith("desktop_tab\t") }.toList()
        }
        val rows = LibraryTab.entries.map { "tab\t${it.name}\t${it.label}" }.toMutableList()
        val document = resource("preferences_global.xml").use {
            DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(it)
        }
        val screens = document.getElementsByTagName("PreferenceScreen")
        for (i in 0 until screens.length) {
            val screen = screens.item(i) as Element
            val parent = screen.parentNode as? Element ?: continue
            if (parent.getAttribute("android:key") == "platforms") {
                val key = screen.getAttribute("android:key")
                val label = screen.getAttribute("android:title")
                rows.add("platform\t$key\t$label")
            }
        }
        for ((key, heading) in informationSections) rows.add("info\t$key\t$heading")
        assertEquals(expected, rows)
    }

    @Test fun ceImageTakesPrecedenceWhenRestoringTabs() {
        assertEquals(LibraryTab.WindowsCe, LibraryTab.selected(true, true))
        assertEquals(LibraryTab.WindowsCe, LibraryTab.selected(false, true))
        assertEquals(LibraryTab.Gizmondo, LibraryTab.selected(true, false))
        assertEquals(LibraryTab.PocketPc, LibraryTab.selected(false, false))
    }
}
