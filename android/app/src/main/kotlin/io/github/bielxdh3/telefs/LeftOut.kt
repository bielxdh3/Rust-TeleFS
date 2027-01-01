package io.github.bielxdh3.telefs

/** Something in a document that is not drawn: a mark stays where it was. */
enum class LeftOut { CHART, DIAGRAM, EQUATION, OBJECT, PICTURE, TEXT_BOX }

/** Stands in a slide's text for an equation that cannot be shown. */
const val NO_EQUATION = "\uE000"
