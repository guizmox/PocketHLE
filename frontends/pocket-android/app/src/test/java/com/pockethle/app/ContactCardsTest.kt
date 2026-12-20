package com.pockethle.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class ContactCardsTest {
    @Test fun escapesFieldsAndPreservesDistinctPhoneNumbers() {
        val batch = ContactCards()
        batch.add("  Zoé, A;B\\C\nUID:1 ", " 123 ")
        batch.add("Zoé, A;B\\C\nUID:1", "123")
        batch.add("Zoé, A;B\\C\nUID:1", "456")
        val expected = listOf("123", "456").joinToString("") {
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Zoé\\, A\\;B\\\\C UID:1\r\nTEL;TYPE=CELL:$it\r\nEND:VCARD\r\n"
        }
        assertEquals(expected, batch.finish())
    }

    @Test fun rejectsEmptyAndOversizedImports() {
        val batch = ContactCards()
        batch.add(null, "123")
        batch.add("Alice", " ")
        assertThrows(IllegalStateException::class.java) { batch.finish() }
        repeat(5000) { batch.add("Name", it.toString()) }
        assertThrows(IllegalStateException::class.java) { batch.add("Name", "5000") }
    }

    @Test fun enforcesUtf8LimitBeforeTheRecordLimit() {
        val batch = ContactCards()
        val name = "漢".repeat(1024)
        assertThrows(IllegalStateException::class.java) {
            repeat(3000) { batch.add(name, it.toString()) }
        }
    }
}
