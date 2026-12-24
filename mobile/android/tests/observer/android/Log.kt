package android.util

object Log {
    val warnings = mutableListOf<String>()
    fun w(tag: String, message: String) = warnings.add(message)
}
