package com.pockethle.app

/** Host pixels only. The guest display and its stylus coordinates never change here. */
internal data class ControlRect(val x: Int, val y: Int, val w: Int, val h: Int)
internal data class PocketPcGeometry(
    val screen: ControlRect,
    val actions: List<ControlRect>,
    val auxiliary: List<ControlRect>,
    val dpad: ControlRect,
    val stick: ControlRect,
) {
    /** Place logical keys in existing touch targets before applying any bank swap. */
    fun withSmartphoneKeys(controller: Boolean): PocketPcGeometry {
        val a = actions
        val t = auxiliary
        // Logical order: *, 3, Enter, 1, 9, 0, 7, #. Toolbar keeps *, 0, #.
        if (controller) {
            return copy(
                actions = listOf(t[0], a[6], a[5], a[1], a[7], t[1], a[2], t[2]),
                auxiliary = listOf(a[3], a[4], a[0]) + t.drop(3),
            )
        }
        // Classic uses the same two 2x2 banks in portrait and landscape.
        // Left: F1, 1 / Enter, 7. Right: 3, F2 / 9, 5.
        return copy(
            actions = listOf(t[0], a[4], a[2], a[1], a[6], t[1], a[3], t[2]),
            auxiliary = listOf(a[0], a[5], a[7]) + t.drop(3),
        )
    }

    companion object {
        fun hostActions(width: Int, height: Int, density: Float, count: Int): PocketPcGeometry {
            require(count > 0)
            val w = width.coerceAtLeast(1)
            val h = height.coerceAtLeast(1)
            val gap = minOf((6 * density).toInt().coerceAtLeast(1), w / (2 * count), h / 8)
            val buttonWidth = minOf((64 * density).toInt().coerceAtLeast(1),
                ((w - gap * (count - 1)) / count).coerceAtLeast(0))
            val buttonHeight = minOf((40 * density).toInt().coerceAtLeast(1), h / 4)
            val x = (w - count * buttonWidth - (count - 1) * gap) / 2
            val y = h - gap - buttonHeight
            val buttons = List(count) { index ->
                ControlRect(x + index * (buttonWidth + gap), y, buttonWidth, buttonHeight)
            }
            val hidden = ControlRect(0, 0, 0, 0)
            return PocketPcGeometry(
                ControlRect(0, 0, w, (y - gap).coerceAtLeast(1)), emptyList(), buttons, hidden, hidden,
            )
        }

        // Action order: A, P2, Action, P1, P4, C, P3, B.
        // Auxiliary order: Tab, Esc, Turbo, Exit, Fullscreen, Rotate.
        fun calculate(width: Int, height: Int, density: Float, bigDirectionalControls: Boolean = false, controller: Boolean = false): PocketPcGeometry {
            if (controller) return PocketPcControllerGeometry.calculate(width, height, density, bigDirectionalControls)
            val w=width.coerceAtLeast(1); val h=height.coerceAtLeast(1)
            fun dp(n: Float)=(n*density).toInt().coerceAtLeast(1)
            val gap=dp(6f); val safety=dp(18f)
            val tablet = minOf(w, h) / density >= 600f
            if(w>h) {
                var side=minOf(dp(140f),w/5,h/2).coerceAtLeast(1)
                val normalPad=minOf(side,h/3).coerceAtLeast(1)
                var pad=if(bigDirectionalControls) minOf(normalPad*4/3,(w-6*gap)/4,(h*.44f).toInt()).coerceAtLeast(normalPad) else normalPad
                val toolbarH=minOf(dp(24f),h/9).coerceAtLeast(1)
                if (!bigDirectionalControls) {
                    val bank=maxOf(side,pad)
                    val nextScale=(w-2*(bank+2*gap))/320+1
                    val cap=(w-320*nextScale)/2-2*gap
                    // Shrink only modestly, only to gain an integer QVGA step,
                    // and keep both columns at least 44dp wide for touch.
                    if (nextScale in 2..4 && h-toolbarH-3*gap>=240*nextScale &&
                        cap>=bank*.9f && cap>=2*dp(44f)+gap) {
                        side=minOf(side,cap);pad=minOf(pad,cap)
                    }
                }
                val padY=h-gap-pad
                val bankStart=maxOf(gap,SnapshotControlGeometry.clearance(density))
                val actionBottom=(padY-safety).coerceAtLeast(bankStart+gap+2)
                val cellW=((side-gap)/2).coerceAtLeast(1)
                val fullHeight=((actionBottom-bankStart-gap)/2).coerceAtLeast(1)
                // Match a phone-sized bank rather than stretching it with tablet height.
                val cellH=if(tablet) minOf(fullHeight,dp(if(bigDirectionalControls) 84f else 104f)) else fullHeight
                val bankTop=if(tablet) maxOf(bankStart,actionBottom-2*cellH-gap) else bankStart
                fun bank(x: Int)=listOf(ControlRect(x,bankTop,cellW,cellH),ControlRect(x+cellW+gap,bankTop,cellW,cellH),
                    ControlRect(x,bankTop+cellH+gap,cellW,cellH),ControlRect(x+cellW+gap,bankTop+cellH+gap,cellW,cellH))
                val left=maxOf(side,pad)+2*gap; val room=(w-2*left).coerceAtLeast(1)
                // Wider guest keys, with a distinct gap before the orange host actions.
                val bw=minOf(dp(64f),((room-6*gap)/6).coerceAtLeast(1))
                val toolbarTop=gap
                val aux=(0..2).map { ControlRect(left+it*(bw+gap),toolbarTop,bw,toolbarH) } +
                    listOf(ControlRect(w-left-3*bw-2*gap,toolbarTop,bw,toolbarH),ControlRect(w-left-2*bw-gap,toolbarTop,bw,toolbarH),ControlRect(w-left-bw,toolbarTop,bw,toolbarH))
                return PocketPcGeometry(ControlRect(left,toolbarTop+toolbarH+gap,room,(h-toolbarTop-toolbarH-2*gap).coerceAtLeast(1)),
                    bank(gap)+bank(w-side-gap),aux,ControlRect(gap,padY,pad,pad),ControlRect(w-gap-pad,padY,pad,pad))
            }
            // Match the landscape calculation after exchanging the screen
            // axes: min(140dp, landscape width/5, landscape height/3).
            // The taller thumb bank also lifts the action rows above it.
            val normalPad=minOf(dp(140f),h/5,w/3).coerceAtLeast(1)
            // Exchange axes so the thumb size remains stable after rotation.
            val pad=if(bigDirectionalControls) minOf(normalPad*4/3,(h-6*gap)/4,(w*.44f).toInt()).coerceAtLeast(normalPad) else normalPad
            val deckH=maxOf(pad,dp(108f))
            val rowH=minOf(dp(44f),h/14).coerceAtLeast(1)
            // Both portrait layouts use the same compact physical toolbar.
            // Derive the Classic banks from its actual top edge so reducing the
            // footer never leaves the controls suspended above unused space.
            val aux=PocketPcControllerGeometry.calculate(w,h,density,bigDirectionalControls).auxiliary
            val toolbarY=aux.first().y
            val deckY=toolbarY-gap-deckH
            val actionY=deckY-safety-2*rowH-gap
            val fullWidth=((w-5*gap)/4).coerceAtLeast(1)
            val cellW=if(tablet) minOf(fullWidth,dp(84f)) else fullWidth
            val rowOrder=listOf(0,1,4,5,2,3,6,7)
            val actions=MutableList(8) { ControlRect(0,0,1,1) }
            rowOrder.forEachIndexed { i,index ->
                val column=i%4
                val x=if(tablet && column>=2) w-gap-(4-column)*cellW-(3-column)*gap else gap+column*(cellW+gap)
                actions[index]=ControlRect(x,actionY+(i/4)*(rowH+gap),cellW,rowH)
            }
            return PocketPcGeometry(ControlRect(0,0,w,(actionY-gap).coerceAtLeast(1)),actions,aux,
                ControlRect(gap,toolbarY-gap-pad,pad,pad),ControlRect(w-gap-pad,toolbarY-gap-pad,pad,pad))
        }
    }
}
