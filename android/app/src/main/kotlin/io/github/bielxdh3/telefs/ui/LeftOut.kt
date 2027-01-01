package io.github.bielxdh3.telefs.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import io.github.bielxdh3.telefs.LeftOut
import io.github.bielxdh3.telefs.R

/** What the document readers call each thing they do not draw. */
@Composable
internal fun leftOutNames(): Map<LeftOut, String> = LeftOut.entries.associateWith {
    stringResource(
        when (it) {
            LeftOut.CHART -> R.string.leftout_chart
            LeftOut.DIAGRAM -> R.string.leftout_diagram
            LeftOut.EQUATION -> R.string.leftout_equation
            LeftOut.OBJECT -> R.string.leftout_object
            LeftOut.PICTURE -> R.string.leftout_picture
            LeftOut.TEXT_BOX -> R.string.leftout_text_box
        },
    )
}
