import javax.inject.Inject

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// Compare the same release number as desktop; Android's test-build suffix is
// a packaging label and must not advertise an older stable APK as an update.
val workspaceVersion = Regex("""version\s*=\s*"([^"]+)"""")
val pocketReleaseVersion = rootProject.file("../../Cargo.toml").readLines().asSequence()
    .map { it.substringBefore('#').trim() }
    .dropWhile { it != "[workspace.package]" }
    .drop(1)
    .takeWhile { !it.startsWith("[") }
    .mapNotNull { workspaceVersion.matchEntire(it)?.groupValues?.get(1) }
    .single()

// Supply the same keystore for every signed build. Never generate a CI key.
val signingStore = System.getenv("POCKETHLE_KEYSTORE")
val signingPassword = System.getenv("POCKETHLE_KEYSTORE_PASSWORD")
val signingAlias = System.getenv("POCKETHLE_KEY_ALIAS")
val signingKeyPassword = System.getenv("POCKETHLE_KEY_PASSWORD")
val signingValues = listOf(signingStore, signingPassword, signingAlias, signingKeyPassword)
check(signingValues.all { it.isNullOrBlank() } || signingValues.all { !it.isNullOrBlank() }) {
    "Provide all four POCKETHLE signing variables, or none for an unsigned APK"
}

val nativeAbi = "arm64-v8a"

android {
    namespace = "com.pockethle.app"
    compileSdk = 35
    buildToolsVersion = "35.0.0"
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "com.pockethle.app"
        minSdk = 24
        targetSdk = 34
        versionCode = 38
        versionName = pocketReleaseVersion
        buildConfigField("String", "UPDATE_VERSION", "\"$pocketReleaseVersion\"")

        ndk {
            abiFilters += nativeAbi
        }
    }

    signingConfigs {
        if (!signingStore.isNullOrBlank()) {
            create("stable") {
                storeFile = file(signingStore)
                storePassword = signingPassword
                keyAlias = signingAlias
                keyPassword = signingKeyPassword
            }
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = false
            if (!signingStore.isNullOrBlank()) signingConfig = signingConfigs.getByName("stable")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures { buildConfig = true }
    sourceSets.getByName("main").assets.srcDir(rootProject.file("../pocket-desktop/assets/input"))
    sourceSets.getByName("main").assets.srcDir(rootProject.file("../shared-assets"))
    sourceSets.getByName("test").resources.srcDir("src/main/res/xml")
    sourceSets.getByName("test").resources.srcDir(rootProject.file("../../crates/pocket-library/tests/data"))
    sourceSets.getByName("test").resources.srcDir(rootProject.file("../pocket-desktop/assets/input"))
}

dependencies {
    testImplementation("junit:junit:4.13.2")
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.activity:activity-ktx:1.9.0")
    implementation("androidx.fragment:fragment-ktx:1.7.1")
    implementation("androidx.recyclerview:recyclerview:1.3.2")
    implementation("androidx.preference:preference-ktx:1.2.1")
    implementation("androidx.constraintlayout:constraintlayout:2.1.4")
    implementation("com.google.android.material:material:1.12.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.8.0")
    implementation("org.json:json:20240303")
}

// A missing native bridge must fail packaging, rather than produce an APK that cannot launch.
val verifyNativeLibraries by tasks.registering {
    doLast {
        check(file("src/main/jniLibs/$nativeAbi/libpockethle_jni.so").isFile) {
            "Missing $nativeAbi native bridge. From repository root: bash tools/build-android-native.sh"
        }
    }
}
tasks.named("preBuild").configure { dependsOn(verifyNativeLibraries) }

@CacheableTask
abstract class GenerateLauncherIcons : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val iconFile: RegularFileProperty

    @get:OutputDirectory
    abstract val resourceDirectory: DirectoryProperty

    @get:Inject
    abstract val fileSystem: FileSystemOperations

    @TaskAction
    fun generate() {
        fileSystem.sync {
            into(resourceDirectory)
            for (density in listOf("mdpi", "hdpi", "xhdpi", "xxhdpi", "xxxhdpi")) {
                from(iconFile) { into("mipmap-$density") }
            }
        }
    }
}

androidComponents {
    onVariants { variant ->
        val icons = tasks.register<GenerateLauncherIcons>(
            "generate${variant.name.replaceFirstChar { it.uppercaseChar() }}LauncherIcons"
        ) {
            iconFile.set(layout.projectDirectory.file("src/main/launcher-icon/ic_launcher.png"))
        }
        variant.sources.res?.addGeneratedSourceDirectory(icons, GenerateLauncherIcons::resourceDirectory)
    }
}
