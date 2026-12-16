import java.io.StringReader
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val localProps = Properties().apply {
    providers.fileContents(rootProject.layout.projectDirectory.file("local.properties"))
        .asText.orNull?.let { load(StringReader(it)) }
}

// The version lives in the workspace Cargo.toml, shared with the Windows app.
val appVersion = providers.fileContents(rootProject.layout.projectDirectory.file("../Cargo.toml")).asText.get()
    .let { Regex("""(?m)^version = "(\d+)\.(\d+)\.(\d+)"""").find(it)!!.destructured.toList() }

android {
    namespace = "io.github.wisnuub.nunudns"
    compileSdk = 35
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "io.github.wisnuub.nunudns"
        minSdk = 26
        targetSdk = 35
        versionCode = appVersion.fold(0) { code, part -> code * 100 + part.toInt() }
        versionName = appVersion.joinToString(".")
        ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64") }
    }

    // Updates only install over a build signed with the same key, so keep this keystore safe.
    // Without it the debug key is used, which is fine for trying things out.
    val releaseStore = localProps.getProperty("RELEASE_STORE_FILE")?.let { file(it) }?.takeIf { it.exists() }
    signingConfigs {
        if (releaseStore != null) create("release") {
            storeFile = releaseStore
            storePassword = localProps.getProperty("RELEASE_STORE_PASSWORD")
            keyAlias = localProps.getProperty("RELEASE_KEY_ALIAS")
            keyPassword = localProps.getProperty("RELEASE_STORE_PASSWORD")
        }
    }

    buildTypes {
        debug { applicationIdSuffix = ".dev" }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    dependenciesInfo { includeInApk = false }
}

// Builds the Rust core for every ABI. Needs `cargo install cargo-ndk` and the rustup targets.
val buildRust by tasks.registering(Exec::class) {
    val workspace = rootProject.layout.projectDirectory.dir("..")
    inputs.files(
        fileTree(workspace.dir("core")) { include("src/**", "Cargo.toml") },
        fileTree(workspace.dir("android/native")) { include("src/**", "Cargo.toml") },
        workspace.file("Cargo.toml"),
        workspace.file("Cargo.lock"),
    )
    outputs.dir(layout.projectDirectory.dir("src/main/jniLibs"))
    workingDir = workspace.asFile
    environment("ANDROID_NDK_HOME", android.ndkDirectory.path)
    val exe = if (System.getProperty("os.name").startsWith("Windows")) ".exe" else ""
    val cargo = file(System.getProperty("user.home") + "/.cargo/bin/cargo$exe")
    environment("PATH", cargo.parent + File.pathSeparator + System.getenv("PATH"))
    commandLine(
        cargo.path, "ndk", "-t", "arm64-v8a", "-t", "armeabi-v7a", "-t", "x86_64", "-P", "26",
        "-o", "android/app/src/main/jniLibs", "build", "--release", "-p", "nunudns-android",
    )
}
tasks.named("preBuild") { dependsOn(buildRust) }

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.12.01"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.core:core-ktx:1.15.0")
}
