plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// android/build.sh sets these from git: the number of commits, and Cargo.toml's
// version with the commit.
val cargoVersion = Regex("""(?m)^version = "([^"]+)"""")
    .find(rootDir.resolve("../Cargo.toml").readText())!!.groupValues[1]

android {
    namespace = "dev.lorendb.filamentmail"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.lorendb.filamentmail"
        minSdk = 28
        targetSdk = 35
        versionCode = System.getenv("FILAMENT_VERSION_CODE")?.toInt() ?: 1
        versionName = System.getenv("FILAMENT_VERSION_NAME") ?: cargoVersion
    }

    // Leave out the dependency list AGP encrypts with Google's key: only Play can
    // read it, and F-Droid's scanner flags it.
    dependenciesInfo {
        includeInApk = false
        includeInBundle = false
    }

    signingConfigs {
        create("release") {
            val storePath = System.getenv("ANDROID_KEYSTORE_PATH")
            if (!storePath.isNullOrBlank()) {
                storeFile = file(storePath)
                storePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("ANDROID_KEY_ALIAS")
                keyPassword = System.getenv("ANDROID_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            val hasReleaseKey = !System.getenv("ANDROID_KEYSTORE_PATH").isNullOrBlank()
            signingConfig = if (hasReleaseKey) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
        }
        debug {
            isDebuggable = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
            // android/build.sh strips release builds itself, with the NDK it
            // compiled with.
            keepDebugSymbols += "**/libfilament_mail.so"
        }
    }
}
