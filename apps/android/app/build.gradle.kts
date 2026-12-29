plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val pilotProfile = providers.gradleProperty("upowPilotProfile")
val pilotAssets = layout.buildDirectory.dir("generated/pilotAssets")

android {
    namespace = "local.upow.testnet1"
    compileSdk = 36
    ndkVersion = "27.1.12297006"

    buildFeatures { buildConfig = true }
    flavorDimensions += "distribution"
    productFlavors {
        create("directTestnet") {
            dimension = "distribution"
            buildConfigField("boolean", "MINING_ENABLED", "true")
            buildConfigField("String", "DISTRIBUTION_FLAVOR", "\"direct-testnet\"")
        }
        create("playStore") {
            dimension = "distribution"
            buildConfigField("boolean", "MINING_ENABLED", "false")
            buildConfigField("String", "DISTRIBUTION_FLAVOR", "\"play-store\"")
        }
    }
    defaultConfig {
        val gateway = providers.gradleProperty("gatewayHost").orElse("193.35.154.178").get()
        require(gateway.matches(Regex("[a-z0-9.-]+")))
        val gatewaysCsv = providers.gradleProperty("gatewayHosts").orElse(gateway).get()
        require(gatewaysCsv.matches(Regex("[a-z0-9.,:-]+")))
        buildConfigField("String", "GATEWAY_HOST", "\"" + gateway + "\"")
        buildConfigField("String", "GATEWAY_HOSTS", "\"" + gatewaysCsv + "\"")
        buildConfigField("String", "NETWORK_NAME", "\"UPOW-TESTNET-2\"")
        buildConfigField("String", "ADDRESS_HRP", "\"ut2\"")
        applicationId = "local.upow.testnet1"
        minSdk = 26
        targetSdk = 35
        versionCode = 10003
        versionName = "1.0.3"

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
