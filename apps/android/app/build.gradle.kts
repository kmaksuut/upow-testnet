plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val pilotProfile = providers.gradleProperty("upowPilotProfile")
val pilotAssets = layout.buildDirectory.dir("generated/pilotAssets")

android {
    namespace = "local.upow.devnet"
    compileSdk = 36
    ndkVersion = "27.1.12297006"

    defaultConfig {
        applicationId = "local.upow.devnet"
        minSdk = 26
        targetSdk = 35
        versionCode = 899
        versionName = "0.8.9-rc.9"

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed explicitly post-build by scripts/build-android-apk.ps1 using owner-controlled external keystore.
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
            if (pilotProfile.isPresent) assets.srcDir(pilotAssets)
        }
    }
}

if (pilotProfile.isPresent) {
    val stagePilotProfile by tasks.registering(Sync::class) {
        from(file(pilotProfile.get())) { rename { "pilot-profile.json" } }
        into(pilotAssets)
    }
    tasks.named("preBuild") { dependsOn(stagePilotProfile) }
}
