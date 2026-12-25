package io.github.bielxdh3.telefs.ui

/** Shows the system's prompt under a title and answers whether the owner proved who they are. Returns how to close it. */
typealias Ask = (title: String, done: (Boolean) -> Unit) -> (() -> Unit)
