import java.io.File
import java.util.Properties

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

val skipRustBuild: Boolean =
    (findProperty("bandd.skipRust")?.toString()?.toBoolean() == true) ||
        (System.getenv("BANDD_SKIP_RUST") == "true")

val rustJniLibsFile: File = layout.buildDirectory.dir("rustJniLibs").get().asFile

val keystorePropertiesFile = rootProject.file("key.properties")
val keystoreProperties = Properties()
if (keystorePropertiesFile.exists()) {
    keystorePropertiesFile.inputStream().use { keystoreProperties.load(it) }
}

android {
    namespace = "io.github.femdiya.bandselector"
    compileSdk = 36
    ndkVersion = "30.0.16248370"

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = "io.github.femdiya.bandselector"
        minSdk = 28
        targetSdk = 36
        versionCode = flutter.versionCode
        versionName = flutter.versionName
        ndk {
            abiFilters.clear()
            abiFilters += "arm64-v8a"
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
            excludes += listOf(
                "lib/armeabi-v7a/**",
                "lib/x86/**",
                "lib/x86_64/**",
            )
        }
    }

    sourceSets {
        getByName("main") {
            if (!skipRustBuild) {
                jniLibs.directories.add(rustJniLibsFile.absolutePath)
            }
        }
    }

    signingConfigs {
        if (keystorePropertiesFile.exists()) {
            create("release") {
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
                storeFile = keystoreProperties.getProperty("storeFile")?.let { rootProject.file(it) }
                storePassword = keystoreProperties.getProperty("storePassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            signingConfig = if (keystorePropertiesFile.exists()) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}

dependencies {
    implementation("com.github.topjohnwu.libsu:core:6.0.0")
    implementation("com.github.topjohnwu.libsu:service:6.0.0")
    testImplementation("junit:junit:4.13.2")
}

val buildRustDaemon by tasks.registering {
    group = "build"
    description = "Cross-compiles the pure-Rust bandd daemon and packages it as libbandd.so"

    val rustDir = rootProject.file("../rust")
    inputs.dir(File(rustDir, "src"))
    inputs.file(File(rustDir, "Cargo.toml"))
    inputs.file(File(rustDir, ".cargo/config.toml"))
    outputs.dir(rustJniLibsFile)

    val abisProp = findProperty("bandd.abis")?.toString()?.takeIf { it.isNotBlank() } ?: "arm64-v8a"
    val sdkRoot = System.getenv("ANDROID_SDK_ROOT")?.takeIf { it.isNotBlank() }
        ?: System.getenv("ANDROID_HOME")?.takeIf { it.isNotBlank() }
        ?: "${System.getProperty("user.home")}/AppData/Local/Android/Sdk"
    val ndkPath = System.getenv("ANDROID_NDK_HOME")?.takeIf { it.isNotBlank() }
        ?: File(sdkRoot, "ndk/30.0.16248370").absolutePath

    doLast {
        val isWindows = System.getProperty("os.name").lowercase().contains("win")
        val homeCargo = File(
            System.getProperty("user.home"),
            if (isWindows) ".cargo/bin/cargo.exe" else ".cargo/bin/cargo",
        )
        val cargoExe = if (homeCargo.exists()) homeCargo.absolutePath else "cargo"

        val abiToTriple = mapOf(
            "arm64-v8a" to "aarch64-linux-android",
            "x86_64" to "x86_64-linux-android",
            "armeabi-v7a" to "armv7-linux-androideabi",
            "x86" to "i686-linux-android",
        )

        val outRoot = rustJniLibsFile
        outRoot.mkdirs()

        val abis = abisProp.split(",").map { it.trim() }.filter { it.isNotEmpty() }
        for (abi in abis) {
            val triple = abiToTriple[abi]
                ?: throw GradleException("Unsupported bandd ABI: $abi")

            val cmd = listOf(
                cargoExe, "ndk",
                "-t", abi,
                "--platform", "28",
                "build", "--release", "--bin", "bandd",
            )
            val pb = ProcessBuilder(cmd)
                .directory(rustDir)
                .inheritIO()
            val env = pb.environment()
            env["ANDROID_NDK_HOME"] = ndkPath
            if (homeCargo.parentFile.exists()) {
                val pathKey = env.keys.firstOrNull { it.equals("PATH", ignoreCase = true) } ?: "PATH"
                val curPath = env[pathKey] ?: ""
                env[pathKey] = "${homeCargo.parentFile.absolutePath}${File.pathSeparator}$curPath"
            }

            val exit = pb.start().waitFor()
            if (exit != 0) {
                throw GradleException("cargo ndk build failed for $abi with exit code $exit")
            }

            val builtBin = File(rustDir, "target/$triple/release/bandd")
            if (!builtBin.exists()) {
                throw GradleException("Expected Rust binary not found at ${builtBin.absolutePath}")
            }
            val abiDir = File(outRoot, abi)
            abiDir.mkdirs()
            val dest = File(abiDir, "libbandd.so")
            builtBin.copyTo(dest, overwrite = true)
            dest.setExecutable(true, false)
        }
    }
}

if (!skipRustBuild) {
    tasks.matching { it.name.startsWith("merge") && it.name.endsWith("JniLibFolders") }
        .configureEach {
            dependsOn(buildRustDaemon)
        }
}
