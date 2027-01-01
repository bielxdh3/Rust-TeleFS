package io.github.bielxdh3.telefs.ui

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState
import io.github.bielxdh3.telefs.JobEnd
import io.github.bielxdh3.telefs.JobKind
import io.github.bielxdh3.telefs.R

fun jobTitle(kind: JobKind) = when (kind) {
    JobKind.Make -> R.string.zipjob_make
    JobKind.Extract -> R.string.zipjob_extract
    JobKind.Download -> R.string.zipjob_download
}

/** The ZIP jobs that were cut off, and why. */
@Composable
fun EndedJobsBar(model: AppModel, state: AppState) {
    if (state.zipEnded.isEmpty()) return
    HorizontalDivider()
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        val lines = state.zipEnded.map { job ->
            val why = when (job.how) {
                JobEnd.Closed -> R.string.zipjob_closed
                JobEnd.TimeUp -> R.string.zipjob_time_up
                JobEnd.NotAllowed -> R.string.zipjob_not_allowed
            }
            stringResource(why, job.name.ifEmpty { stringResource(jobTitle(job.kind)) })
        }
        Text(
            lines.joinToString("\n"),
            Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite },
            color = MaterialTheme.colorScheme.error,
        )
        LinkButton(stringResource(R.string.zipjob_ok), model::dismissZipEnded)
    }
}
