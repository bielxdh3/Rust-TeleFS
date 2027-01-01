package io.github.bielxdh3.telefs

import uniffi.telefs_android_bridge.BridgeException

/** Whether [failure] is the drive's file list having been saved by a newer TeleFS. */
fun savedByNewer(failure: Throwable?) = (failure as? BridgeException.Failed)?.code == "unsupported_schema"
