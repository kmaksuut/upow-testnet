plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val pilotProfile = providers.gradleProperty("upowPilotProfile")
val pilotAssets = layout.buildDirectory.dir("generated/pilotAssets")

android {
    namespace = "local.upow.testnet1"
    compileSdk = 36
    ndkVersion = "27.1.12297006"

    buildFeatures {
        buildConfig = true
        compose = true
    }

    defaultConfig {
        val gateway = providers.gradleProperty("gatewayHost").orElse("193.35.154.178").get()
        require(gateway.matches(Regex("[a-z0-9.-]+")))
        val gatewaysCsv = providers.gradleProperty("gatewayHosts").orElse(gateway).get()
        require(gatewaysCsv.matches(Regex("[a-z0-9.,:-]+")))
        buildConfigField("String", "GATEWAY_HOST", "\"" + gateway + "\"")
        val officialPool = providers.gradleProperty("upowPoolAddress").orNull.orEmpty()
        val officialPin = providers.gradleProperty("upowPoolPin").orNull.orEmpty()
        require((officialPool.isEmpty() && officialPin.isEmpty()) ||
                (officialPool.matches(Regex("[0-9.]{7,15}:[0-9]{1,5}")) && officialPin.matches(Regex("[a-f0-9]{64}"))))
        buildConfigField("String", "OFFICIAL_POOL", "\"" + officialPool + "\"")
        buildConfigField("String", "OFFICIAL_POOL_PIN", "\"" + officialPin + "\"")
        buildConfigField("String", "GATEWAY_HOSTS", "\"" + gatewaysCsv + "\"")
        buildConfigField("String", "NETWORK_NAME", "\"UPOW-TESTNET-2\"")
        buildConfigField("String", "ADDRESS_HRP", "\"ut2\"")
        applicationId = "local.upow.testnet1"
        minSdk = 26
        targetSdk = 35
        versionCode = 10010
        versionName = "1.0.9"

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    flavorDimensions += "distribution"
    productFlavors {
        create("directTestnet") {
            dimension = "distribution"
            buildConfigField("boolean", "MINING_ENABLED", "true")
            buildConfigField("boolean", "ALLOW_SELF_UPDATE", "true")
            buildConfigField("String", "DISTRIBUTION_FLAVOR", "\"direct-testnet\"")
        }
        create("playStore") {
            dimension = "distribution"
            applicationIdSuffix = ".play"
            buildConfigField("boolean", "MINING_ENABLED", "false")
            buildConfigField("boolean", "ALLOW_SELF_UPDATE", "false")
            buildConfigField("String", "DISTRIBUTION_FLAVOR", "\"play-store\"")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "release-rules.pro")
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
            jniLibs.setSrcDirs(emptyList<String>())
            if (pilotProfile.isPresent) assets.srcDir(pilotAssets)
        }
        getByName("directTestnet") {
            manifest.srcFile("src/directTestnet/AndroidManifest.xml")
        }
        getByName("playStore") {
            manifest.srcFile("src/playStore/AndroidManifest.xml")
        }
    }
    testOptions {
        unitTests.isReturnDefaultValues = true
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.12.01"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-core")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("com.google.zxing:core:3.5.3")
    debugImplementation("androidx.compose.ui:ui-tooling")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}

if (pilotProfile.isPresent) {
    val stagePilotProfile by tasks.registering(Sync::class) {
        from(file(pilotProfile.get())) { rename { "pilot-profile.json" } }
        into(pilotAssets)
    }
    tasks.named("preBuild") { dependsOn(stagePilotProfile) }
}
