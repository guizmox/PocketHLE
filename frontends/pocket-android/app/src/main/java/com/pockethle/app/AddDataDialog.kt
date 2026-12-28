package com.pockethle.app

import android.content.Context
import android.view.KeyEvent

internal class AddDataDialog(context: Context, hostKey: (KeyEvent) -> Boolean) : ControllerDialog(context, hostKey) {
    fun setChoices(
        items: List<String>,
        searchable: Boolean = false,
        initialSelection: Int = 0,
        choose: (Int) -> Unit,
    ) {
        var visible = items.indices.toList()
        val adapter = android.widget.ArrayAdapter(context, android.R.layout.simple_list_item_1, items.toMutableList())
        val list = android.widget.ListView(context).apply {
            this.adapter = adapter
            setOnItemClickListener { _, _, index, _ -> visible.getOrNull(index)?.let(choose) }
        }
        val container = android.widget.LinearLayout(context).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            if (searchable) {
                addView(android.widget.EditText(context).apply {
                    hint = "Filter by executable name or folder"
                    setSingleLine(true)
                    addTextChangedListener(object : android.text.TextWatcher {
                        override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
                        override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                            val query = s.toString().replace('\\', '/').lowercase(java.util.Locale.ROOT)
                            visible = items.indices.filter { items[it].replace('\\', '/').lowercase(java.util.Locale.ROOT).contains(query) }
                            adapter.setNotifyOnChange(false)
                            adapter.clear()
                            adapter.addAll(visible.map { items[it] })
                            adapter.notifyDataSetChanged()
                            list.setSelection(0)
                        }
                        override fun afterTextChanged(s: android.text.Editable?) = Unit
                    })
                })
            }
            addView(list, android.widget.LinearLayout.LayoutParams(android.view.ViewGroup.LayoutParams.MATCH_PARENT,
                (context.resources.displayMetrics.heightPixels * 0.45f).toInt()))
        }
        setView(container)
        setOnShowListener { list.requestFocus(); list.setSelection(initialSelection.coerceAtLeast(0)) }
    }
}
