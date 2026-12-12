package com.pockethle.app

internal data class DisplayRect(val left: Int, val top: Int, val width: Int, val height: Int)

/** Largest whole-image step that fits; small viewports fit proportionally. */
internal fun displayRect(viewW: Int, viewH: Int, shownW: Int, shownH: Int): DisplayRect {
    require(shownW > 0 && shownH > 0)
    if (shownW > viewW || shownH > viewH) return aspectDisplayRect(viewW,viewH,shownW,shownH)
    val scale=minOf(viewW/shownW,viewH/shownH)
    val w=shownW*scale;val h=shownH*scale
    return DisplayRect((viewW-w)/2,(viewH-h)/2,w,h)
}

/** PocketPC standard-aspect presentation steps use QVGA, independent of native LCD or GLES density.
 * The produced high-density texture is sampled directly at the chosen size.
 * Fullscreen retains aspect fit; Gizmondo retains produced-image integer fitting.
 */
internal fun renderedDisplayRect(viewW:Int,viewH:Int,nativeW:Int,nativeH:Int,renderW:Int,renderH:Int,turn:Int,pocketPc:Boolean=false,fullscreen:Boolean=false):DisplayRect {
    require(nativeW>0 && nativeH>0 && renderW>0 && renderH>0)
    val quarter=turn==90 || turn==270
    val w=if(quarter) renderH else renderW;val h=if(quarter) renderW else renderH
    if(fullscreen) return aspectDisplayRect(viewW,viewH,w,h)
    val logicalW=if(quarter) nativeH else nativeW
    val logicalH=if(quarter) nativeW else nativeH
    val standardLandscape=logicalW.toLong()*3==logicalH.toLong()*4
    val standardPortrait=logicalW.toLong()*4==logicalH.toLong()*3
    val stepW=if(standardLandscape)320 else if(standardPortrait)240 else logicalW
    val stepH=if(standardLandscape)240 else if(standardPortrait)320 else logicalH
    if (pocketPc && !standardLandscape && !standardPortrait) {
        return aspectDisplayRect(viewW,viewH,logicalW,logicalH)
    }
    return if(pocketPc) displayRect(viewW,viewH,stepW,stepH)
        else displayRect(viewW,viewH,w,h)
}
internal fun displayPointToGuest(x: Float,y: Float,viewW: Int,viewH: Int,nativeW: Int,nativeH: Int,turn: Int,pocketPc: Boolean=false,fullscreen: Boolean=false,renderW:Int=nativeW,renderH:Int=nativeH): Pair<Int,Int>? {
    if(viewW<=0 || viewH<=0 || nativeW<=0 || nativeH<=0 || renderW<=0 || renderH<=0) return null
    val quarter=turn==90 || turn==270
    val w=if(quarter) nativeH else nativeW;val h=if(quarter) nativeW else nativeH
    val rect=renderedDisplayRect(viewW,viewH,nativeW,nativeH,renderW,renderH,turn,pocketPc,fullscreen)
    val dx=x-rect.left;val dy=y-rect.top
    if(dx<0 || dy<0 || dx>=rect.width || dy>=rect.height) return null
    val px=(dx*w/rect.width).toInt().coerceIn(0,w-1);val py=(dy*h/rect.height).toInt().coerceIn(0,h-1)
    return when(turn) { 90 -> py to (w-1-px);180 -> (w-1-px) to (h-1-py);270 -> (h-1-py) to px;else -> px to py }
}

/** Input sources supply display directions; only the central key sender applies this. */
internal fun displayDirectionToGuest(vk:Int,turns:Int):Int {
    val directions=listOf(0x26,0x27,0x28,0x25)
    val index=directions.indexOf(vk)
    return if(index<0) vk else directions[(index-(turns%4)+4)%4]
}
internal fun displayVectorToGuest(x:Float,y:Float,turns:Int):Pair<Float,Float> =
    when(turns%4) { 1->y to -x;2->-x to -y;3->-y to x;else->x to y }

/** Aspect fit shared by controller fullscreen rendering, layout and inverse input. */
internal fun aspectDisplayRect(viewW:Int,viewH:Int,nativeW:Int,nativeH:Int):DisplayRect {
    val w=viewW.coerceAtLeast(1);val h=viewH.coerceAtLeast(1)
    val nw=nativeW.coerceAtLeast(1).toLong();val nh=nativeH.coerceAtLeast(1).toLong()
    val width:Int;val height:Int
    if(w.toLong()*nh<=h.toLong()*nw) {width=w;height=(w*nh/nw).toInt().coerceAtLeast(1)}
    else {height=h;width=(h*nw/nh).toInt().coerceAtLeast(1)}
    return DisplayRect((w-width)/2,(h-height)/2,width,height)
}

/** Host presentation density only: never enlarge the CPU pixel payload or guest coordinates.
 * Passing this size through renderedDisplayRect retains GLES integer fit and small-screen downscale.
 */
internal fun gizmondoPresentationSize(nativeW:Int,nativeH:Int,textureW:Int,textureH:Int,policy:Int):Pair<Int,Int> {
    val qvga = (nativeW == 320 && nativeH == 240) || (nativeW == 240 && nativeH == 320)
    val requested = when(policy) {
        2 -> 2
        6 -> 3
        7 -> 4
        3 -> if(qvga) 2 else 1
        4 -> if(qvga) 3 else 1
        5 -> if(qvga) 4 else 1
        else -> 1
    }
    val scale = if(maxOf(nativeW,nativeH) > 8192 / requested) 1 else requested
    return maxOf(textureW,nativeW*scale) to maxOf(textureH,nativeH*scale)
}

/** Inset both sides of the actual image, excluding letterboxing and controls. */
internal fun DisplayRect.overlayBounds(surfaceLeft: Int, surfaceTop: Int, gap: Int): DisplayRect =
    DisplayRect(surfaceLeft + left + gap, surfaceTop + top + gap,
        (width - 2 * gap).coerceAtLeast(0), (height - 2 * gap).coerceAtLeast(0))
