# Match cargo ndk and the APK minimum SDK. Set the ABI before Unicorn
# probes the host CPU so its build selects the ARM64 backend.
set(ANDROID_ABI "arm64-v8a" CACHE STRING "" FORCE)
set(ANDROID_PLATFORM android-24 CACHE STRING "" FORCE)
set(ANDROID_STL c++_static CACHE STRING "" FORCE)

if(DEFINED ENV{ANDROID_NDK_HOME})
    include("$ENV{ANDROID_NDK_HOME}/build/cmake/android.toolchain.cmake")
elseif(DEFINED ENV{ANDROID_NDK_ROOT})
    include("$ENV{ANDROID_NDK_ROOT}/build/cmake/android.toolchain.cmake")
else()
    message(FATAL_ERROR "Set ANDROID_NDK_HOME or ANDROID_NDK_ROOT")
endif()
