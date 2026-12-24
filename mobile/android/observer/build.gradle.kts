plugins {
    id("org.jetbrains.kotlin.jvm")
}

// The replay supplies its own android.* classes with SDK_INT fixed at JVM startup.
sourceSets.test {
    java.srcDir("../tests/observer")
    kotlin {
        srcDirs("../tests", "../app/src/main/kotlin", "../service/src/main/java", "../core/src/main/java")
        include(
            "observer/**/*.kt",
            "app/NetworkReportsTest.kt",
            "com/follow/clash/plugins/DefaultNetworkWatcher.kt",
            "com/follow/clash/service/NetworkObserver.kt",
            "com/follow/clash/core/*.kt",
        )
    }
}

dependencies {
    testImplementation(libs.gson)
    testImplementation(libs.junit)
}

val replays = listOf(35, 31, 30, 28, 27, 26, 25, 24).map { sdk ->
    tasks.register<Test>("testApi$sdk") {
        val tests = sourceSets.test.get()
        testClassesDirs = tests.output.classesDirs
        classpath = tests.runtimeClasspath
        useJUnit()
        systemProperty("observer.sdk", sdk)
    }
}

tasks.register("testDebugUnitTest") {
    dependsOn(replays)
}
