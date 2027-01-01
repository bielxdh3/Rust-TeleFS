package io.github.bielxdh3.telefs

/** Something in a document that is not drawn: a mark stays where it was. */
enum class LeftOut { CHART, DIAGRAM, EQUATION, OBJECT, PICTURE, TEXT_BOX }

/** Stands in a slide's text for an equation that cannot be shown. */
const val NO_EQUATION = "\uE000"

/** What a DrawingML graphic is, from the address that names its kind. */
internal fun graphicKind(uri: String) = when {
    "chart" in uri.substringAfterLast('/') -> LeftOut.CHART
    "diagram" in uri.substringAfterLast('/') -> LeftOut.DIAGRAM
    else -> LeftOut.OBJECT
}
