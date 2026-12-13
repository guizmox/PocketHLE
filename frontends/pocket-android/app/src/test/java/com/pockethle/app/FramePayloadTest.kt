package com.pockethle.app

import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class FramePayloadTest {
    private fun payload(vararg words: Int, pixelBytes: Int = 0): ByteArray =
        ByteBuffer.allocate(words.size * 4 + pixelBytes).order(ByteOrder.LITTLE_ENDIAN).apply {
            words.forEach { putInt(it) }
        }.array()

    @Test fun nativeFramesRetainTheOriginalWireFormat() {
        val frame = decodeFramePayload(payload(2, 1, pixelBytes = 8))!!
        assertEquals(FramePayload(2, 1, 2, 1, 8), frame)
    }

    @Test fun highResolutionDoesNotChangeGuestCoordinates() {
        for (scale in 2..4) {
            val textureWidth = 320 * scale
            val textureHeight = 240 * scale
            val frame = decodeFramePayload(
                payload(-1, 320, 240, textureWidth, textureHeight, pixelBytes = textureWidth * textureHeight * 4),
            )
            assertEquals(FramePayload(320, 240, textureWidth, textureHeight, 20), frame)
        }
    }

    @Test fun sharedFramesCarryOnlyGeometryAndIdentity() {
        for(scale in 1..4) {
            val raw=payload(-2,320,240,320*scale,240*scale,42,0)
            assertEquals(28,raw.size)
            assertEquals(FramePayload(320,240,320*scale,240*scale,28,42),decodeFramePayload(raw))
        }
        assertNull(decodeFramePayload(payload(-2,320,240,320,240,0,0)))
        assertNull(decodeFramePayload(payload(-2,320,240,320,240,1)))
        assertNull(decodeFramePayload(payload(-2,320,240,640,240,1,0)))
        assertNull(decodeFramePayload(payload(-2,320,240,320,240,1,0,pixelBytes=4)))
    }

    @Test fun packedFramesKeepTwoBytesPerPixelAndBacklight() {
        val raw=payload(-3,3,1,21,pixelBytes=6)
        assertEquals(FramePayload(3,1,3,1,16,rgb565=true,backlight=21),decodeFramePayload(raw))
        assertEquals(11,decodeFramePayload(payload(-3,1,1,0,pixelBytes=2))!!.backlight)
        assertNull(decodeFramePayload(payload(-3,3,1,21,pixelBytes=5)))
        assertNull(decodeFramePayload(payload(-3,3,1,21,pixelBytes=8)))
        assertNull(decodeFramePayload(payload(-3,0,1,21)))
        assertNull(decodeFramePayload(payload(-3,Int.MAX_VALUE,Int.MAX_VALUE,21)))
    }
    @Test fun malformedAndTruncatedImagesAreRejected() {
        assertNull(decodeFramePayload(ByteArray(7)))
        assertNull(decodeFramePayload(payload(-1, 240)))
        assertNull(decodeFramePayload(payload(0, 320)))
        assertNull(decodeFramePayload(payload(240, 320)))
        assertNull(decodeFramePayload(payload(Int.MAX_VALUE, Int.MAX_VALUE)))
        assertNull(decodeFramePayload(payload(-1, 2, 1, 3, 2, pixelBytes = 32)))
        assertNull(decodeFramePayload(payload(-1, 2, 1, 4, 3, pixelBytes = 48)))
        assertNull(decodeFramePayload(payload(-1, 2, 1, 10, 5, pixelBytes = 200)))
        assertNull(decodeFramePayload(payload(-1, 2, 1, 4, 2, pixelBytes = 31)))
        assertNull(decodeFramePayload(payload(-1, 2, 1, 8, 4, pixelBytes = 127)))
    }

    @Test fun uploadReusesStorageAndSkipsHeadersAndTrailingBytes() {
        val uploads = FrameUploadBuffer()
        val raw = byteArrayOf(0, 1, 2, 3, 4, 5)
        val packed = uploads.stage(raw, 2, 2)
        org.junit.Assert.assertTrue(packed.isDirect)
        assertEquals(2, packed.remaining())
        assertEquals(2, packed.get().toInt())
        val next = uploads.stage(raw, 3, 2)
        org.junit.Assert.assertSame(packed, next)
        assertEquals(0, next.position())
        assertEquals(3, next.get().toInt())
        val rgba = uploads.stage(raw, 1, 4)
        assertEquals(4, rgba.remaining())
        assertEquals(4, rgba.get(3).toInt())
        uploads.release()
        org.junit.Assert.assertNotSame(rgba, uploads.stage(raw, 1, 4))
    }

    @Test(expected = IllegalArgumentException::class)
    fun uploadRejectsTruncatedPixels() {
        FrameUploadBuffer().stage(ByteArray(10), 8, 4)
    }
}
