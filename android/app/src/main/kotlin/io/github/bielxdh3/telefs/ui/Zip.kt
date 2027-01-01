package io.github.bielxdh3.telefs.ui

import androidx.compose.runtime.Composable
import io.github.bielxdh3.telefs.AppModel
import io.github.bielxdh3.telefs.AppState

@Composable
fun ZipBar(model: AppModel, state: AppState) = Unit

/** How a folder of the phone is sent. */
@Composable
fun SendFolderDialog(onFiles: () -> Unit, onZip: () -> Unit, onClose: () -> Unit) = Unit
