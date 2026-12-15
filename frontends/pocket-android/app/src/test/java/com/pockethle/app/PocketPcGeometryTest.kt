package com.pockethle.app

import org.junit.Assert.*
import org.junit.Test

class PocketPcGeometryTest {
    @Test fun classicSmartphoneRowsAndTouchTargetsMatchInBothOrientations() {
        for ((w, h) in listOf(360 to 800, 800 to 360, 800 to 1200, 1200 to 800)) {
            for (big in listOf(false, true)) {
                val base = PocketPcGeometry.calculate(w, h, 1f, big, false)
                val phone = base.withSmartphoneKeys(false)
                val keys = (phone.actions + phone.auxiliary.take(3))
                    .zip(pocketPcActionLabels(true) + listOf("F1", "F2", "5")).toMap()
                assertEquals(11, keys.size)
                val rows = base.actions.sortedWith(compareBy<ControlRect> { it.y }.thenBy { it.x })
                assertEquals(listOf("F1", "1", "3", "F2", "Enter", "7", "9", "5"),
                    rows.map { keys.getValue(it) })
                assertEquals(listOf("*", "0", "#"), base.auxiliary.take(3).map { keys.getValue(it) })
                assertEquals(base.auxiliary.drop(3), phone.auxiliary.drop(3))
                assertEquals(base.screen, phone.screen)
                assertEquals(base.dpad, phone.dpad)
                assertEquals(base.stick, phone.stick)
            }
        }
    }

    @Test fun controllerSmartphoneRetainsTheOriginalDiamond() {
        for ((w, h) in listOf(360 to 800, 800 to 360)) {
            val base = PocketPcGeometry.calculate(w, h, 1f, false, true)
            val phone = base.withSmartphoneKeys(true)
            val a = base.actions
            val t = base.auxiliary
            assertEquals(listOf(t[0], a[6], a[5], a[1], a[7], t[1], a[2], t[2]), phone.actions)
            assertEquals(listOf(a[3], a[4], a[0]) + t.drop(3), phone.auxiliary)
        }
    }

    @Test fun hostActionsReserveOnlyTheirOwnRowInBothOrientations() {
        for ((w, h) in listOf(360 to 800, 800 to 360, 132 to 250, 250 to 132)) {
            val layout = PocketPcGeometry.hostActions(w, h, 1f, 3)
            assertEquals(w, layout.screen.w)
            assertTrue(layout.actions.isEmpty())
            assertEquals(0, layout.dpad.w)
            assertEquals(0, layout.stick.w)
            assertEquals(3, layout.auxiliary.size)
            val last = layout.auxiliary.last()
            assertTrue(kotlin.math.abs(layout.auxiliary.first().x - (w - last.x - last.w)) <= 1)
            layout.auxiliary.forEach { button ->
                assertTrue(button.x >= 0 && button.x + button.w <= w)
                assertTrue(button.y >= layout.screen.h && button.y + button.h <= h)
                assertTrue(button.w > 0 && button.h > 0)
            }
            layout.auxiliary.zipWithNext().forEach { (left, right) ->
                assertTrue(left.x + left.w < right.x)
            }
        }
    }

    @org.junit.Test
    fun portraitToolbarIsIdenticalForClassicAndController() {
        for (density in listOf(1f, 2f, 2.625f, 3f)) {
            for ((width,height) in listOf(320 to 480,360 to 800,412 to 915,800 to 1280)) {
                for (big in listOf(false,true)) {
                    val w=(width*density).toInt();val h=(height*density).toInt()
                    val classic=PocketPcGeometry.calculate(w,h,density,big,false)
                    val controller=PocketPcGeometry.calculate(w,h,density,big,true)
                    org.junit.Assert.assertEquals(classic.auxiliary,controller.auxiliary)
                    org.junit.Assert.assertTrue(classic.dpad.y+classic.dpad.h<classic.auxiliary.first().y)
                    org.junit.Assert.assertTrue(classic.stick.y+classic.stick.h<classic.auxiliary.first().y)
                }
            }
        }
    }

    private fun overlaps(a:ControlRect,b:ControlRect)=a.x<b.x+b.w && b.x<a.x+a.w && a.y<b.y+b.h && b.y<a.y+a.h
    @Test fun portraitThumbControlsMatchLandscapeSizeAndLiftActionRows() {
        for(density in listOf(1f,2f,2.625f,3f)) for(size in listOf(360 to 800,412 to 915,480 to 960,800 to 1280)) {
            val w=(size.first*density).toInt();val h=(size.second*density).toInt()
            val portrait=PocketPcGeometry.calculate(w,h,density)
            val landscape=PocketPcGeometry.calculate(h,w,density)
            assertEquals(landscape.dpad.w,portrait.dpad.w)
            assertEquals(landscape.stick.w,portrait.stick.w)
            assertEquals(portrait.dpad.w,portrait.stick.w)
            val gap=(6*density).toInt().coerceAtLeast(1)
            val oldPad=minOf((112*density).toInt(),(w-6*gap)/3).coerceAtLeast(1)
            assertTrue("portrait grows at $size / $density",portrait.dpad.w>oldPad)
            val oldDeck=maxOf(oldPad,(108*density).toInt().coerceAtLeast(1))
            val rowH=minOf((44*density).toInt().coerceAtLeast(1),h/14).coerceAtLeast(1)
            val oldActionY=h-gap-oldDeck-(18*density).toInt().coerceAtLeast(1)-2*rowH-gap
            assertTrue(portrait.actions.minOf { it.y }<oldActionY)
        }
    }
    @Test fun phoneRotationKeepsControlsSeparateFromSurfaceAndThumbs() {
        for(density in listOf(1f,2f,2.625f,3f)) for(size in listOf(360 to 800,412 to 915,800 to 360,915 to 412,1280 to 800)) {
            val w=(size.first*density).toInt();val h=(size.second*density).toInt()
            val layout=PocketPcGeometry.calculate(w,h,density)
            val zones=layout.actions+layout.auxiliary+listOf(layout.dpad,layout.stick,layout.screen)
            zones.forEach { r -> assertTrue("positive $r",r.w>0 && r.h>0);assertTrue("bounds $r",r.x>=0 && r.y>=0 && r.x+r.w<=w && r.y+r.h<=h) }
            for(i in zones.indices) for(j in i+1 until zones.size) assertFalse("overlap $i/$j at $size density $density",overlaps(zones[i],zones[j]))
            layout.actions.forEach { assertTrue("thumb safety gap",it.y+it.h+16*density<=layout.dpad.y) }
            if(w>h) assertTrue(layout.actions[0].y>layout.auxiliary[0].y)
            else {
                assertTrue(layout.auxiliary.all { it.y>=layout.dpad.y+layout.dpad.h })
                assertEquals(1,layout.auxiliary.map { it.y }.distinct().size)
                val controller=PocketPcGeometry.calculate(w,h,density,false,true)
                assertEquals(controller.auxiliary,layout.auxiliary)
            }
        }
    }
    @Test fun bigEnlargesOnlyThumbTargetsWithoutOverlapsInEitherOrientation() {
        for(density in listOf(1f,2f,2.625f,3f)) for(size in listOf(320 to 480,360 to 800,412 to 915,800 to 360,915 to 412,1280 to 800)) {
            val w=(size.first*density).toInt(); val h=(size.second*density).toInt()
            val normal=PocketPcGeometry.calculate(w,h,density)
            val big=PocketPcGeometry.calculate(w,h,density,true)
            assertTrue("larger arrows at $size",big.dpad.w>normal.dpad.w)
            assertTrue(big.dpad.w<=normal.dpad.w*4/3)
            assertEquals(big.dpad.w,big.stick.w)
            assertEquals(PocketPcGeometry.calculate(h,w,density,true).dpad.w,big.dpad.w)
            normal.actions.zip(big.actions).forEach { (a,b) ->
                assertEquals("action width stays normal",a.w,b.w)
                assertTrue("only thumb targets grow",b.h<=a.h)
            }
            if(w<=h) normal.actions.zip(big.actions).forEach { (a,b) -> assertEquals(a.h,b.h) }
            val zones=big.actions+big.auxiliary+listOf(big.dpad,big.stick,big.screen)
            zones.forEach { r -> assertTrue(r.w>0 && r.h>0);assertTrue("bounds $r",r.x>=0 && r.y>=0 && r.x+r.w<=w && r.y+r.h<=h) }
            for(i in zones.indices) for(j in i+1 until zones.size) assertFalse("Big overlaps $i/$j at $size",overlaps(zones[i],zones[j]))
            big.actions.forEach { assertTrue(it.y+it.h+16*density<=big.dpad.y) }
        }
    }

    @Test fun nativeIntegerScaleAndTouchMappingSurviveAllPresentationTurns() {
        for(native in listOf(240 to 320,480 to 640)) for(turn in listOf(0,90,180,270)) {
            val quarter=turn==90 || turn==270
            val w=if(quarter) native.second else native.first;val h=if(quarter) native.first else native.second
            for(room in listOf(1080 to 1800,1800 to 800,3840 to 2160)) {
                val rect=displayRect(room.first,room.second,w,h)
                assertEquals(0,rect.width%w);assertEquals(0,rect.height%h)
                assertTrue(rect.width/w >= 1);assertEquals(rect.width/w,rect.height/h)
                val point=displayPointToGuest((rect.left+rect.width/2).toFloat(),(rect.top+rect.height/2).toFloat(),room.first,room.second,native.first,native.second,turn)
                assertNotNull(point);assertTrue(point!!.first in 0 until native.first);assertTrue(point.second in 0 until native.second)
            }
        }
    }
    @Test fun vgaUsesQvgaStepsAndStillMapsToEveryNativePixel() {
        for (turn in listOf(0,90,180,270)) {
            val rect=renderedDisplayRect(1400,1800,640,480,1280,960,turn,true)
            val stepW=if(turn%180==0)320 else 240
            val stepH=if(turn%180==0)240 else 320
            assertEquals(0,rect.width%stepW)
            assertEquals(0,rect.height%stepH)
            val corners=listOf(rect.left.toFloat() to rect.top.toFloat(),
                (rect.left+rect.width-1f) to (rect.top+rect.height-1f))
            val expected=when(turn) {
                90 -> listOf(0 to 479,639 to 0)
                180 -> listOf(639 to 479,0 to 0)
                270 -> listOf(639 to 0,0 to 479)
                else -> listOf(0 to 0,639 to 479)
            }
            corners.zip(expected).forEach { (p,want) ->
                assertEquals(want,displayPointToGuest(p.first,p.second,1400,1800,640,480,turn,true,false,1280,960))
            }
        }
    }

    @Test fun arrowsAndStylusUseTheSameSingleInverseImageTurn() {
        val keys=listOf(0x26,0x27,0x28,0x25)
        val vectors=listOf(0f to -1f,1f to 0f,0f to 1f,-1f to 0f)
        for(turn in 0..3) for(index in keys.indices) {
            val expected=(index-turn+4)%4
            assertEquals(keys[expected],displayDirectionToGuest(keys[index],turn))
            val v=vectors[index]
            val actual=displayVectorToGuest(v.first,v.second,turn)
            assertEquals(vectors[expected].first,actual.first,0f)
            assertEquals(vectors[expected].second,actual.second,0f)
            assertEquals(keys[index],displayDirectionToGuest(displayDirectionToGuest(keys[index],turn),(4-turn)%4))
            assertEquals(0x0d,displayDirectionToGuest(0x0d,turn))
        }
        assertEquals(0x25,displayDirectionToGuest(0x26,1))
    }

}
