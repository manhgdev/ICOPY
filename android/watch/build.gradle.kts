plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "local.icopy"
    compileSdk = 35

    defaultConfig {
        applicationId = (project.findProperty("ICOPY_APP_ID") as String?) ?: "local.icopy"
        minSdk = 29
        targetSdk = 35
        versionCode = ((project.findProperty("ICOPY_WEAR_VERSION_CODE") as String?) ?: "10001").toInt()
        versionName = (project.findProperty("ICOPY_VERSION_NAME") as String?) ?: "0.1.0"
    }

    signingConfigs {
        val storeFilePath = System.getenv("ICOPY_KEYSTORE_PATH")
        if (!storeFilePath.isNullOrBlank()) {
            create("release") {
                storeFile = file(storeFilePath)
                storePassword = System.getenv("ICOPY_KEYSTORE_PASSWORD") ?: ""
                keyAlias = System.getenv("ICOPY_KEY_ALIAS") ?: ""
                keyPassword = System.getenv("ICOPY_KEY_PASSWORD") ?: ""
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfigs.findByName("release")?.let { signingConfig = it }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin { jvmToolchain(17) }

dependencies {
    implementation("com.google.android.gms:play-services-wearable:19.0.0")
    implementation("androidx.core:core:1.15.0")
}
