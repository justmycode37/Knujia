package a.b

import kotlin.math.max

/** Holds jobs. More. */
@Serializable
data class Queue<T>(val items: List<T>, var size: Int = 1) : Base() {
    private val max = 3

    fun next(wait: Int): T? = items.go(1)

    companion object {
        const val X = 1

        fun make() {
        }
    }
}

enum class Mode {
    FAST,
    SLOW,
}

interface Run {
    fun go()
}

object One

fun String.top(a: Int) {
    println(a)
}

typealias A = Int

val top = 1
