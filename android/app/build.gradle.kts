plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

kotlin {
    jvmToolchain(21)
}

// Der Signierschlüssel liegt außerhalb des Repos; ohne ihn bleibt das Release-APK unsigniert.
val releaseKey = file("${System.getProperty("user.home")}/.android/airmic-release.jks")
val releasePass = file("${System.getProperty("user.home")}/.android/airmic-release.pass")

android {
    namespace = "com.example.airmic"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.example.airmic"
        // 29 = Android 10, ab da spricht das System selbst TLS 1.3.
        minSdk = 29
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
    }

    signingConfigs {
        if (releaseKey.exists() && releasePass.exists()) {
            create("release") {
                val pass = releasePass.readText().trim()
                storeFile = releaseKey
                storePassword = pass
                keyAlias = "airmic"
                keyPassword = pass
            }
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.findByName("release")
        }
    }

    buildFeatures {
        compose = true
    }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.material3)
    implementation(libs.coroutines.android)
    implementation(libs.zxing.embedded)
}
