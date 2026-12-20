package com.pockethle.app

import com.pockethle.app.AddDataModel.Destination
import org.junit.Assert.assertEquals
import org.junit.Test

class AddDataModelTest {
    private val game = GameEntry(
        "test", "Test", null, "game.exe", "game.cab", 0, null,
        GameSettings("unicorn", 0, 0, "portrait", "none")
    )

    @Test fun deviceRootIsAvailableForPocketPcAndCeOnly() {
        val folders = listOf(Destination.APPLICATION_FOLDER, Destination.MY_DOCUMENTS)
        assertEquals(folders + Destination.DEVICE_ROOT, Destination.options(game))
        assertEquals(folders + Destination.DEVICE_ROOT, Destination.options(game.copy(isWindowsCe = true)))
        assertEquals(folders + Destination.SD_CARD, Destination.options(game.copy(isGizmondo = true)))
        assertEquals(
            listOf(Destination.FLASH_DISK2, Destination.FLASH_DISK, Destination.WINDOWS, Destination.SD_CARD),
            Destination.options(game.copy(isGizmondo = true, isGizmondoShell = true))
        )
    }
}
