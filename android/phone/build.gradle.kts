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
        versionCode = ((project.findProperty("ICOPY_VERSION_CODE") as String?) ?: "1").toInt()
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
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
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
    implementation("com.google.android.gms:play-services-code-scanner:16.1.0")
    implementation("androidx.core:core:1.15.0")
    implementation("androidx.fragment:fragment:1.8.6")
    implementation("androidx.biometric:biometric:1.1.0")
    implementation("androidx.browser:browser:1.8.0")
}
