package androidx.core.content

inline fun <reified T> Any.getSystemService(): T? = this as? T
