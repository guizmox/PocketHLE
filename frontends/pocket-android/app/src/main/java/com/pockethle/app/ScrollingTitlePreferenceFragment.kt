package com.pockethle.app

import android.text.TextUtils
import androidx.fragment.app.Fragment
import androidx.fragment.app.FragmentManager
import android.widget.TextView
import androidx.preference.PreferenceFragmentCompat
import androidx.preference.PreferenceGroupAdapter
import androidx.preference.PreferenceScreen
import androidx.preference.PreferenceViewHolder
import androidx.recyclerview.widget.RecyclerView

/** Keep preference rows tappable while Android scrolls titles that exceed their width. */
abstract class ScrollingTitlePreferenceFragment : PreferenceFragmentCompat() {
    // AndroidX creates list/edit dialogs outside our own dialog builders.
    private val dialogKeys = object : FragmentManager.FragmentLifecycleCallbacks() {
        override fun onFragmentStarted(fm: FragmentManager, f: Fragment) {
            if (f is androidx.preference.PreferenceDialogFragmentCompat)
                f.dialog?.setOnKeyListener(DialogMenuKeys())
        }
    }

    override fun onStart() {
        super.onStart()
        parentFragmentManager.registerFragmentLifecycleCallbacks(dialogKeys, false)
    }

    override fun onStop() {
        parentFragmentManager.unregisterFragmentLifecycleCallbacks(dialogKeys)
        super.onStop()
    }

    override fun onCreateAdapter(preferenceScreen: PreferenceScreen): RecyclerView.Adapter<*> =
        object : PreferenceGroupAdapter(preferenceScreen) {
            override fun onBindViewHolder(holder: PreferenceViewHolder, position: Int) {
                super.onBindViewHolder(holder, position)
                (holder.findViewById(android.R.id.title) as? TextView)?.apply {
                    setSingleLine(true)
                    ellipsize = TextUtils.TruncateAt.MARQUEE
                    marqueeRepeatLimit = -1
                    isSelected = true
                }
            }
        }
}
