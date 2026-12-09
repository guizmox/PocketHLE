package com.pockethle.app

import android.content.Context
import android.util.AttributeSet
import android.view.View
import android.view.MotionEvent
import android.view.ViewGroup
import android.widget.Button

/** Separate touch targets; blank areas let the game surface receive the stylus. */
class PocketPcControls(context: Context, attrs: AttributeSet? = null) : ViewGroup(context, attrs) {
    private val dp=resources.displayMetrics.density
    private val style=ConsoleControlStyle(dp)
    internal val aim=StylusStickView(context)
    private val aimTouchTarget = object : android.widget.FrameLayout(context) {
        init { isMotionEventSplittingEnabled = true; addView(aim, LayoutParams(-1, -1)) }
        override fun dispatchTouchEvent(event: MotionEvent): Boolean {
            if (controllerLayout && event.actionMasked == MotionEvent.ACTION_DOWN
                && !ovalTouchContains(event.x, event.y, width, height)) return false
            return super.dispatchTouchEvent(event)
        }
    }
    val dpad=TouchDpad(context)
    private val keys=linkedMapOf<Int,Button>()
    private val originalActions=listOf(R.id.btn_a,R.id.btn_ppc_app2,R.id.btn_action,R.id.btn_ppc_app1,
        R.id.btn_ppc_app4,R.id.btn_c,R.id.btn_ppc_app3,R.id.btn_b)
    private val actions: List<Int>
        get() = pocketPcButtonOrder(swapButtonGroups, controllerLayout).map { originalActions[it] }
    private var smartphoneLayout = false
    private fun isDiamond(id: Int) = if (smartphoneLayout)
        id == R.id.btn_turbo || actions.indexOf(id) in listOf(2, 4, 6)
        else actions.indexOf(id) in listOf(0, 2, 5, 7)
    private fun isToolbar(id: Int) = if (smartphoneLayout)
        actions.indexOf(id) in listOf(0, 5, 7) || id in auxiliary.drop(3)
        else id in auxiliary
    var swapButtonGroups: Boolean = false
        set(value) {
            if (field == value) return
            clearPressedControls(); field=value; updateButtonShapes(); requestLayout()
        }
    private val guestAuxiliary = listOf(R.id.btn_soft1, R.id.btn_soft2, R.id.btn_turbo)
    private val hostActions = listOf(R.id.btn_stop_emulation, R.id.btn_fullscreen, R.id.btn_rotate_game)
    private val auxiliary = guestAuxiliary + hostActions
    internal var hostActionsOnly = false
        set(value) {
            if (field == value) return
            clearPressedControls()
            field = value
            val visibility = if (value) View.GONE else View.VISIBLE
            (originalActions + guestAuxiliary).forEach { keys.getValue(it).visibility = visibility }
            dpad.visibility = visibility
            aimTouchTarget.visibility = visibility
            requestLayout()
        }
    internal var geometry=PocketPcGeometry.calculate(1,1,dp)
    init {
        dpad.translucentStyle = true
        layoutDirection=View.LAYOUT_DIRECTION_LTR
        isMotionEventSplittingEnabled=true
        fun button(id: Int,label: String,host: Boolean=false) {
            val b=object : Button(context) {
                override fun dispatchTouchEvent(event: MotionEvent): Boolean {
                    // Reject empty oval corners before OnTouchListener consumes
                    // DOWN. ViewGroup can then try the adjacent action button.
                    // Once accepted, MOVE/UP/CANCEL keep their existing owner.
                    if (controllerLayout && isDiamond(id)
                        && event.actionMasked == MotionEvent.ACTION_DOWN
                        && !ovalTouchContains(event.x, event.y, width, height)) return false
                    return super.dispatchTouchEvent(event)
                }
            }.apply {
                this.id=id; text=label; textSize=if(host) 13f else 16f; contentDescription=label
                minWidth=0; minimumWidth=0; minHeight=0; minimumHeight=0; setPadding(0,0,0,0)
                setTextColor(0xb8ffffff.toInt()); background=style.backgroundShape(host, translucent=true)
                backgroundTintList=null; stateListAnimator=null
            }
            keys[id]=b;addView(b)
        }
        originalActions.zip(pocketPcActionLabels(false)).forEach { (id,label)->button(id,label) }
        auxiliary.zip(listOf("Tab","Esc","Turbo","Exit","Full","↻")).forEachIndexed { index,(id,label)->button(id,label,index>=3) }
        auxiliary.forEach { id ->
            val hostAction = id in hostActions
            keys.getValue(id).apply {
                background = style.toolbarBackground(hostAction)
                setTextColor(style.toolbarTextColors(hostAction))
            }
        }
        keys.getValue(R.id.btn_rotate_game).contentDescription="Rotate game screen"
        keys.getValue(R.id.btn_rotate_game).textSize=24f
        addView(dpad);addView(aimTouchTarget)
    }
    var controllerLayout: Boolean = false
        set(value) {
            if (field == value) return
            clearPressedControls(); field = value
            updateButtonShapes()
            keys.getValue(R.id.btn_action).text = if (smartphoneLayout) "Enter" else if (value) "Act." else "Action"
            auxiliary.forEach { id -> keys.getValue(id).textSize = if (value) 11f else if (id == R.id.btn_rotate_game) 24f else 13f }
            requestLayout()
        }
    var bigDirectionalControls: Boolean = false
        set(value) {
            if (field == value) return
            clearPressedControls()
            field = value
            requestLayout()
        }
    private fun updateButtonShapes() {
        (actions + auxiliary).forEach { id -> keys.getValue(id).apply {
            val host = id in hostActions
            background=if (isToolbar(id)) style.toolbarBackground(host)
                else style.backgroundShape(oval=controllerLayout && isDiamond(id), translucent=true)
            if (isToolbar(id)) setTextColor(style.toolbarTextColors(host))
            else setTextColor(0xb8ffffff.toInt())
            if (id in actions || smartphoneLayout) textSize=16f
        } }
    }
    fun configure(config: LauncherConfig, settings: GameSettings = GameSettings.default()) {
        clearPressedControls()
        smartphoneLayout = settings.pocketpcPhoneSoftkeys
        keys.getValue(R.id.btn_soft1).apply {
            text=if(settings.pocketpcPhoneSoftkeys) "F1" else "Tab"
            contentDescription=if(settings.pocketpcPhoneSoftkeys) "Left soft key (F1)" else "Tab"
        }
        keys.getValue(R.id.btn_soft2).apply {
            text=if(settings.pocketpcPhoneSoftkeys) "F2" else "Esc"
            contentDescription=if(settings.pocketpcPhoneSoftkeys) "Right soft key (F2)" else "Escape"
        }
        keys.getValue(R.id.btn_turbo).apply {
            text=if(settings.pocketpcPhoneSoftkeys) "5" else "Turbo"
            contentDescription=if(settings.pocketpcPhoneSoftkeys) "Numeric key 5" else "Turbo"
        }
        originalActions.zip(pocketPcActionLabels(settings.pocketpcPhoneSoftkeys))
            .forEach { (id, label) ->
                keys.getValue(id).apply {
                    text = label
                    contentDescription = if (settings.pocketpcPhoneSoftkeys) "Phone key $label" else label
                }
            }
        swapButtonGroups = settings.pocketpcSwapButtonGroups
        controllerLayout = config.pocketpcTouchLayout == "controller"
        bigDirectionalControls = config.pocketpcControlsSize == "big"
        updateButtonShapes()
        requestLayout()
    }
    fun clearPressedControls() { keys.values.forEach { it.isPressed=false }; dpad.clearInput(); aim.clearInput() }
    override fun onMeasure(widthMeasureSpec: Int,heightMeasureSpec: Int) {
        val w=MeasureSpec.getSize(widthMeasureSpec);val h=MeasureSpec.getSize(heightMeasureSpec)
        setMeasuredDimension(w,h)
        fun measure(view: View, rect: ControlRect) {
            view.measure(MeasureSpec.makeMeasureSpec(rect.w, MeasureSpec.EXACTLY),
                MeasureSpec.makeMeasureSpec(rect.h, MeasureSpec.EXACTLY))
        }
        if (hostActionsOnly) {
            geometry = PocketPcGeometry.hostActions(w, h, dp, hostActions.size)
            hostActions.forEachIndexed { index, id ->
                measure(keys.getValue(id), geometry.auxiliary[index])
            }
            return
        }
        geometry=PocketPcGeometry.calculate(w,h,dp,bigDirectionalControls,controllerLayout)
        if (smartphoneLayout) {
            // Swap existing slots only; keep the screen, D-pad and stick unchanged.
            val a=geometry.actions
            val tools=geometry.auxiliary
            geometry=geometry.copy(
                // *, 3, Enter, 1, 9, 0, 7, #.
                actions=listOf(tools[0],a[6],a[5],a[1],a[7],tools[1],a[2],tools[2]),
                // F1, F2, 5; emulator buttons retain their existing slots.
                auxiliary=listOf(a[3],a[4],a[0])+tools.drop(3),
            )
        }
        (actions + auxiliary).forEach { id ->
            if (smartphoneLayout || controllerLayout || id in auxiliary) {
                val button = keys.getValue(id)
                val rect = if (id in actions) geometry.actions[actions.indexOf(id)] else geometry.auxiliary[auxiliary.indexOf(id)]
                val desired = android.util.TypedValue.applyDimension(android.util.TypedValue.COMPLEX_UNIT_SP,
                    if (isToolbar(id)) 12f else 16f, resources.displayMetrics)
                val pixels = minOf(desired, rect.h * (if (isToolbar(id)) .55f else .32f), rect.w / (button.text.length.coerceAtLeast(1) * .65f))
                button.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, pixels.coerceAtLeast(1f))
            }
        }
        actions.forEachIndexed { i,id->measure(keys.getValue(id),geometry.actions[i]) }
        auxiliary.forEachIndexed { i,id->measure(keys.getValue(id),geometry.auxiliary[i]) }
        measure(dpad,geometry.dpad);measure(aimTouchTarget,geometry.stick)
    }
    override fun onLayout(changed:Boolean,l:Int,t:Int,r:Int,b:Int) {
        fun place(view: View,rect: ControlRect) { view.layout(rect.x,rect.y,rect.x+rect.w,rect.y+rect.h) }
        if (hostActionsOnly) {
            hostActions.forEachIndexed { index, id -> place(keys.getValue(id), geometry.auxiliary[index]) }
            return
        }
        actions.forEachIndexed { i,id->place(keys.getValue(id),geometry.actions[i]) }
        auxiliary.forEachIndexed { i,id->place(keys.getValue(id),geometry.auxiliary[i]) }
        place(dpad,geometry.dpad);place(aimTouchTarget,geometry.stick)
    }
}
